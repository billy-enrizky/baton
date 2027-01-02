use anyhow::Result;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rusqlite::{
    functions::FunctionFlags, params, params_from_iter, types::ValueRef, Connection, OpenFlags,
    OptionalExtension, Transaction, TransactionBehavior,
};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::types::{
    GoalStatus, PermissionMode, ProviderId, ProviderKey, SessionMode, TurnPhase, TurnUsage,
};

/// The prefix `persist_tool_records` writes on a failed tool call. Step
/// retention keeps failed steps, so the prune rule matches this marker.
pub(crate) const FAILED_TOOL_MARKER: &str = "✗";

#[derive(Debug, Clone)]
pub struct ScheduleRow {
    pub id: String,
    pub thread_id: String,
    pub prompt: String,
    pub expression: String,
    pub next_run_at: String,
    pub last_run_at: Option<String>,
    pub created_at: String,
    pub enabled: bool,
    pub claimed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRunRow {
    pub id: String,
    pub schedule_id: String,
    pub thread_id: String,
    pub trigger: String,
    pub status: String,
    pub fired_for: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingResumeRow {
    pub thread_id: String,
    pub turn: i64,
    pub provider: ProviderKey,
    pub prompt: String,
    /// Unix seconds. The retry is due when this instant has passed.
    pub due_at: i64,
    /// The provider reset that queued this row, so one window gets one attempt.
    pub reset_stamp: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProjectRow {
    pub root: String,
    pub name: String,
    pub added_at: String,
    pub last_opened_at: String,
}

#[derive(Debug, Clone)]
pub struct ThreadRow {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub current_provider: ProviderId,
    /// The stored name, kept verbatim so an agent Baton does not know is never
    /// reported as a built-in one.
    pub provider_key: crate::types::ProviderKey,
    pub current_model: Option<String>,
    /// True when `current_model` is the user's explicit choice, false when the
    /// model is inherited from the resolved profile or provider default. A
    /// profile switch, edit, or delete clears only an inherited model; a
    /// legacy row with a stored model defaults to false so a switch still
    /// follows the new profile.
    pub model_explicit: bool,
    pub reasoning_effort: Option<String>,
    pub permission_mode: PermissionMode,
    pub goal: Option<String>,
    /// True while the goal status is paused. Kept alongside `goal_status` so
    /// existing callers and wire fields keep one boolean to test.
    pub goal_paused: bool,
    /// The provider or local lifecycle state. Active and paused are produced
    /// locally; blocked, limited, and complete arrive from provider goal
    /// frames.
    pub goal_status: GoalStatus,
    /// When the goal clock started counting. A resume shifts it forward by the
    /// paused span, so the clock never counts paused time.
    pub goal_started_at: Option<String>,
    /// Set while the goal clock is frozen (paused, blocked, limited, or
    /// complete); the elapsed span ends here.
    pub goal_paused_at: Option<String>,
    /// Number of goal checks observed for the current objective. Incremented
    /// by the Claude adapter's goal check frames and reset on a new objective.
    pub goal_checks: i64,
    /// The newest goal check reason, kept with the objective for `/goal`,
    /// `/status`, and the extension banner.
    pub goal_last_check: Option<String>,
    pub session_mode: SessionMode,
    pub pinned: bool,
    pub pin_order_key: Option<String>,
    /// Set together: when the snooze was requested and when it ends.
    pub snoozed_at: Option<String>,
    pub snoozed_until: Option<String>,
    /// Hidden from the default thread list and the inbox while set.
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// The repository identity in effect when the thread was created. Worktree
    /// threads keep it after the worktree directory is removed.
    pub project_root: Option<String>,
    /// The role whose prompt shapes this thread's turns, when pinned.
    pub role: Option<String>,
}

/// The stored goal clock. `started_at` is the instant counting began, already
/// shifted forward by every paused span; `paused_at` is set only while paused,
/// so elapsed time is `(paused_at or now) - started_at`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GoalClock {
    pub started_at: Option<String>,
    pub paused_at: Option<String>,
}

/// The goal fields one update leaves stored. Returned from the same
/// transaction so a caller never reports defaults after a failed read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalUpdate {
    pub clock: GoalClock,
    pub changed: bool,
    pub checks: i64,
    pub last_check: Option<String>,
}

impl GoalClock {
    /// Elapsed seconds at `now`. Paused spans are already removed from
    /// `started_at`, so a paused clock ends at `paused_at`.
    pub fn elapsed_seconds(&self, now: chrono::DateTime<chrono::Utc>) -> Option<i64> {
        let started = chrono::DateTime::parse_from_rfc3339(self.started_at.as_deref()?)
            .ok()?
            .with_timezone(&chrono::Utc);
        let end = match self.paused_at.as_deref() {
            Some(paused_at) => chrono::DateTime::parse_from_rfc3339(paused_at)
                .ok()?
                .with_timezone(&chrono::Utc),
            None => now,
        };
        Some((end - started).num_seconds().max(0))
    }
}

/// Why an archive or unarchive did or did not change a thread. A running turn
/// is the claim that keeps a thread from being hidden mid-flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveOutcome {
    Archived,
    Unarchived,
    AlreadyArchived,
    NotArchived,
    RunningTurn,
    NotFound,
}

/// Why a delete did or did not remove a thread. A thread with live work is
/// refused before any row is touched, because another process is writing to
/// it. Queued messages do not block: nothing should run after the user deletes
/// the session, so they are deleted with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted { ids: Vec<String> },
    NotFound,
    OpenWork(ThreadOpenWork),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinMoveOutcome {
    Moved,
    AlreadyFirst,
    AlreadyLast,
    NotPinned,
    NotFound,
}

#[derive(Debug, Clone)]
pub struct TurnRow {
    pub thread_id: String,
    pub turn: i64,
    pub provider: ProviderId,
    pub provider_key: crate::types::ProviderKey,
    pub model: Option<String>,
    /// The named profile that ran this turn, if any.
    pub profile: Option<String>,
    pub phase: TurnPhase,
    pub error: Option<String>,
    pub provider_turn_id: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub owner_pid: Option<u32>,
    pub owner_start: Option<String>,
    pub owner_grant_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TurnSelection<'a> {
    pub model: Option<&'a str>,
    pub profile: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRow {
    pub grant_id: String,
    pub installation_id: String,
    pub secret_hash: String,
    pub scopes: Vec<String>,
    pub permission_ceiling: String,
    pub project_allowlist: Vec<String>,
    pub issued_at: String,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSummary {
    pub grant_id: String,
    pub scopes: Vec<String>,
    pub permission_ceiling: String,
    pub project_allowlist: Vec<String>,
    pub issued_at: String,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAuditEvent {
    pub actor: String,
    pub environment: String,
    pub target: Option<String>,
    pub thread_id: Option<String>,
    pub action: String,
    pub scope: String,
    pub confirmation: String,
    pub payload_digest: String,
    pub result: String,
    pub retention: String,
    /// Optional readable JSON document with non-sensitive outcome fields that
    /// would otherwise exist only inside the payload digest.
    pub metadata: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct NewReviewNote<'a> {
    pub path: &'a str,
    pub line: usize,
    pub added: bool,
    pub body: &'a str,
    pub diff_fingerprint: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEventRow {
    pub id: i64,
    pub actor: String,
    pub environment: String,
    pub target: Option<String>,
    pub thread_id: Option<String>,
    pub action: String,
    pub scope: String,
    pub confirmation: String,
    pub payload_digest: String,
    pub result: String,
    pub created_at: String,
    pub retention: String,
    pub metadata: Option<String>,
}

/// One completed renewal: the window before the change, the resulting row, and
/// the audit event written with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewedGrant {
    pub previous_expires_at: String,
    pub grant: GrantSummary,
    pub event: AuditEventRow,
}

/// The three outcomes of a renewal attempt. A revoked grant is named rather
/// than folded into "missing", because the operator has to pair again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenewGrantOutcome {
    Renewed(Box<RenewedGrant>),
    Missing,
    Revoked,
}

impl GrantRow {
    pub fn summary(&self) -> GrantSummary {
        GrantSummary {
            grant_id: self.grant_id.clone(),
            scopes: self.scopes.clone(),
            permission_ceiling: self.permission_ceiling.clone(),
            project_allowlist: self.project_allowlist.clone(),
            issued_at: self.issued_at.clone(),
            expires_at: self.expires_at.clone(),
            revoked_at: self.revoked_at.clone(),
            label: self.label.clone(),
        }
    }
}

#[derive(Debug)]
pub enum StartBudgetAppend {
    Accepted(Box<AuditEventRow>),
    Refused { used: u64, cap: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostClaimRow {
    pub host_id: String,
    pub kind: String,
    pub installation_id: String,
    pub pid: u32,
    pub process_start: String,
    pub claimed_at: String,
    pub heartbeat_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostClaimAttempt {
    Claimed(HostClaimRow),
    Owned { pid: u32, process_start: String },
    OpenWork { pid: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeoverAttempt {
    Taken(HostClaimRow),
    NoClaim,
    Changed { pid: u32, process_start: String },
    NotLive { pid: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeoverSettlement {
    pub turns: usize,
    pub runs: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSettlement {
    pub tasks: usize,
    pub turns: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostWorkSettlement {
    pub turns: usize,
    pub tasks: usize,
    pub runs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunVerdict {
    Completed,
    Partial,
    Failed,
    Cancelled,
    NeedsReview,
    NeedsInput,
}

impl RunVerdict {
    pub const ALL: [RunVerdict; 6] = [
        RunVerdict::Completed,
        RunVerdict::Partial,
        RunVerdict::Failed,
        RunVerdict::Cancelled,
        RunVerdict::NeedsReview,
        RunVerdict::NeedsInput,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RunVerdict::Completed => "completed",
            RunVerdict::Partial => "partial",
            RunVerdict::Failed => "failed",
            RunVerdict::Cancelled => "cancelled",
            RunVerdict::NeedsReview => "needs_review",
            RunVerdict::NeedsInput => "needs_input",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotTheHost {
    pub owner_pid: Option<u32>,
    pub host_id: Option<String>,
}

impl fmt::Display for NotTheHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.owner_pid, self.host_id.as_deref()) {
            (Some(pid), Some(host_id)) => formatter.write_str(&format!(
                "not_the_host: the store is claimed by pid {pid} as host {host_id}"
            )),
            (Some(pid), None) => {
                formatter.write_str(&format!("not_the_host: the store is claimed by pid {pid}"))
            }
            (None, _) => {
                formatter.write_str("not_the_host: this store no longer has a live host claim")
            }
        }
    }
}

impl std::error::Error for NotTheHost {}

/// A client found a live host claim without carrying that host's generation.
/// The message is the operator-facing exit-4 refusal, without the `baton: `
/// prefix that the binary adds on stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientRefusal {
    pub owner_pid: u32,
    pub owner_start: String,
}

impl fmt::Display for ClientRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&format!(
            "pid {} started {} owns this store; stop it or use baton host takeover --pid {}",
            self.owner_pid, self.owner_start, self.owner_pid
        ))
    }
}

impl std::error::Error for ClientRefusal {}

impl ClientRefusal {
    pub fn exit_code(&self) -> i32 {
        4
    }
}

#[derive(Debug, Clone)]
pub struct RetryableTurnRow {
    pub turn: i64,
    pub provider: crate::types::ProviderKey,
    pub model: Option<String>,
    pub phase: TurnPhase,
    pub error_preview: Option<String>,
    pub message_id: i64,
    pub prompt_preview: String,
    pub prompt_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadOpenWork {
    Turn,
    Queue,
    NativeRewind,
    Orchestration,
}

impl ThreadOpenWork {
    /// The plain-English reason a delete refusal quotes to the user.
    pub fn delete_detail(self) -> &'static str {
        match self {
            ThreadOpenWork::Turn => "a turn is running",
            ThreadOpenWork::Queue => "queued messages are pending",
            ThreadOpenWork::NativeRewind => "a native rewind is pending",
            ThreadOpenWork::Orchestration => "an orchestration is running",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmitRefused(pub ThreadOpenWork);

impl fmt::Display for SubmitRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.0 {
            ThreadOpenWork::Turn => "a turn is already running for this thread",
            ThreadOpenWork::Queue => {
                "the thread has queued messages; send or clear them before starting a turn"
            }
            ThreadOpenWork::NativeRewind => "a provider-native rewind is still pending",
            ThreadOpenWork::Orchestration => "an orchestration is still running for this thread",
        })
    }
}

impl std::error::Error for SubmitRefused {}

/// A submission refused because its thread was deleted before the transaction
/// took the write lock. Nothing was written for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadMissing;

impl fmt::Display for ThreadMissing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the thread no longer exists")
    }
}

impl std::error::Error for ThreadMissing {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPlan {
    pub provider: crate::types::ProviderKey,
    pub plan_id: Option<String>,
    pub turn_id: Option<String>,
    pub entries: Vec<crate::types::PlanEntry>,
    pub explanation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRow {
    pub id: i64,
    pub kind: String,
    pub message: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRequestRow {
    pub id: i64,
    pub project: String,
    pub config_sha256: String,
    pub grant_id: String,
    pub actor: String,
    pub requested_at: String,
    pub status: String,
    pub decided_at: Option<String>,
    pub decided_by: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderSessionRow {
    pub thread_id: String,
    /// The stored name, including a configured agent Baton does not know yet.
    pub provider: crate::types::ProviderKey,
    pub native_session_id: String,
    pub model: Option<String>,
    pub rollout_path: Option<String>,
    pub updated_at: String,
    /// The named profile that opened this native session, if any. A turn with
    /// a different profile must not resume it.
    pub profile: Option<String>,
    /// The native Codex profile that opened this session, if any. A turn or
    /// native operation under a different binding must not reuse it.
    pub codex_profile: Option<String>,
    /// The digest of that native Codex profile's args, or `"invalid"`.
    pub codex_profile_digest: Option<String>,
    /// Highest turn this provider's native session has already seen.
    pub covered_turn: i64,
}

#[derive(Debug, Clone)]
pub struct OrchestrationRunRow {
    pub id: String,
    pub goal: String,
    pub coordinator_provider: ProviderId,
    pub coordinator_model: String,
    pub summary: Option<String>,
    pub plan_json: String,
    pub status: String,
    pub dirty_source: bool,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub archived_at: Option<String>,
    pub owner_pid: Option<u32>,
    pub owner_start: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OrchestrationTaskRow {
    pub id: String,
    pub run_id: String,
    pub position: i64,
    pub title: String,
    pub provider: crate::types::ProviderKey,
    pub model: String,
    pub prompt: String,
    pub worktree_path: Option<String>,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    pub thread_id: Option<String>,
    pub status: String,
    pub merged_at: Option<String>,
    pub pr_url: Option<String>,
    pub snapshot_base: Option<String>,
    pub snapshot_tree: Option<String>,
    pub reasoning_effort: Option<String>,
    pub text: Option<String>,
    pub error: Option<String>,
    pub review_status: Option<String>,
    pub review_text: Option<String>,
    pub reviewed_at: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub keep_open: bool,
}

/// One worker that cannot continue without a person. The question is already
/// extracted from the worker's last message so a caller never has to parse it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerQuestionRow {
    pub task_id: String,
    pub run_id: String,
    pub thread_id: String,
    pub title: String,
    pub question: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct ReviewNoteRow {
    pub id: i64,
    pub thread_id: String,
    pub turn: i64,
    pub path: String,
    pub line: usize,
    pub added: bool,
    pub body: String,
    pub diff_fingerprint: String,
    pub created_at: String,
    pub sent_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MessageSearchRow {
    pub message_id: i64,
    pub thread_id: String,
    pub title: String,
    pub turn: i64,
    pub role: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub text: String,
    pub created_at: String,
}

/// One durable queued follow-up. The id stays stable until the row is
/// deleted or drained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMessage {
    pub id: i64,
    pub text: String,
}

/// An in-progress `/queue edit` draft. `queue_id` is the stable queued row
/// the edit started on, so a restore can refuse a draft whose target is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEditDraft {
    pub queue_id: i64,
    pub body: String,
}

/// The result of one remote per-follow-up delete. The delete, audit row, and
/// idempotency claim commit together, so a retry can never delete twice or
/// report success while the row is still present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueDeleteOutcome {
    Deleted {
        message: QueuedMessage,
        event: Box<AuditEventRow>,
    },
    Replayed(String),
    Missing,
    Conflict(String),
}

/// Inputs for one atomic remote queued follow-up edit.
pub struct QueueEditParams<'a> {
    pub thread_id: &'a str,
    pub id: i64,
    pub new_text: &'a str,
    pub key: &'a str,
    pub operation: &'a str,
    pub response: &'a str,
}

/// The result of one remote per-follow-up edit. The text update, draft
/// cleanup, audit row, and idempotency claim commit in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueEditOutcome {
    Edited {
        message: QueuedMessage,
        event: Box<AuditEventRow>,
    },
    Replayed(String),
    Missing,
    Conflict(String),
}

/// The result of one remote queue add. The queue row, audit row, and
/// idempotency claim commit together, so a retry cannot enqueue twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueAddOutcome {
    Added { id: i64, event: Box<AuditEventRow> },
    Replayed(String),
    Conflict(String),
}

/// The result of one remote queue clear. The delete, audit row, and
/// idempotency claim commit together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueClearOutcome {
    Cleared {
        count: usize,
        event: Box<AuditEventRow>,
    },
    Replayed(String),
    Conflict(String),
}

#[derive(Debug, Clone)]
pub struct MessageRow {
    pub id: i64,
    pub thread_id: String,
    pub turn: i64,
    pub role: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub text: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct SubagentRow {
    pub id: i64,
    pub thread_id: String,
    pub turn: i64,
    pub provider: String,
    pub call_id: Option<String>,
    pub name: String,
    pub detail: Option<String>,
    pub effort: Option<String>,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NativeRewindPending {
    pub thread_id: String,
    pub provider: ProviderId,
    pub turn: i64,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct CheckpointRow {
    pub thread_id: String,
    pub turn: i64,
    pub git_ref: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct MemoryRow {
    pub id: i64,
    /// `global` or `project`.
    pub scope: String,
    /// Empty for global memories.
    pub cwd: String,
    pub text: String,
    pub created_at: String,
    pub updated_at: String,
}

const MEMORY_TEXT_LIMIT: usize = 2000;
const MEMORY_SCOPE_LIMIT: i64 = 200;
pub const RECENT_FILE_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveReply {
    pub text: String,
    pub provider: String,
    pub model: Option<String>,
    pub turn: i64,
}

/// The profile and native Codex binding a stored rate-limit snapshot belongs
/// to. The empty profile names the provider entry, matching `profile_cooldowns`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RateLimitBinding {
    pub profile: String,
    pub codex_profile_digest: Option<String>,
}

impl RateLimitBinding {
    pub fn new(profile: Option<&str>, codex_profile_digest: Option<&str>) -> Self {
        Self {
            profile: profile.unwrap_or("").to_string(),
            codex_profile_digest: codex_profile_digest.map(str::to_string),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileCooldownRow {
    pub provider: ProviderId,
    pub profile: String,
    pub until: String,
    pub updated_at: String,
    /// The native Codex profile digest that was active when the cooldown was
    /// recorded. A different current binding makes the row stale.
    pub codex_profile_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSignOutRow {
    pub provider: ProviderId,
    pub profile: String,
    pub signed_out_at: String,
    /// The native Codex profile digest that was active when the sign-out was
    /// recorded. A different current binding makes the row stale.
    pub codex_profile_digest: Option<String>,
}

/// One provider child to record: its identity, its owner, and where it runs.
#[derive(Debug, Clone, Copy)]
pub struct ProviderProcess<'a> {
    pub pid: u32,
    pub provider: ProviderId,
    pub port: Option<u16>,
    pub command: &'a str,
    pub process_start: Option<&'a str>,
    pub cwd: &'a str,
    pub owner_pid: u32,
    pub owner_start: Option<&'a str>,
    pub host_id: Option<&'a str>,
}

/// One orchestration run to create: its goal, coordinator, and stored plan.
#[derive(Debug, Clone, Copy)]
pub struct NewOrchestrationRun<'a> {
    pub id: &'a str,
    pub goal: &'a str,
    pub coordinator_provider: ProviderId,
    pub coordinator_model: &'a str,
    pub summary: Option<&'a str>,
    pub plan_json: &'a str,
    pub dirty_source: bool,
}

impl<'a> NewOrchestrationRun<'a> {
    pub fn new(
        id: &'a str,
        goal: &'a str,
        coordinator_provider: ProviderId,
        coordinator_model: &'a str,
        summary: Option<&'a str>,
        plan_json: &'a str,
        dirty_source: bool,
    ) -> Self {
        Self {
            id,
            goal,
            coordinator_provider,
            coordinator_model,
            summary,
            plan_json,
            dirty_source,
        }
    }
}

/// One orchestration task to insert, in column order.
#[derive(Debug, Clone, Copy)]
pub struct NewOrchestrationTask<'a> {
    pub id: &'a str,
    pub run_id: &'a str,
    pub position: i64,
    pub title: &'a str,
    pub provider: &'a crate::types::ProviderKey,
    pub model: &'a str,
    pub prompt: &'a str,
    pub worktree_path: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub commit_sha: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub status: &'a str,
    pub text: Option<&'a str>,
    pub error: Option<&'a str>,
    pub created_at: &'a str,
    pub finished_at: Option<&'a str>,
    pub snapshot_base: Option<&'a str>,
    pub snapshot_tree: Option<&'a str>,
    pub reasoning_effort: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct ProviderProcessRow {
    pub pid: u32,
    pub provider: ProviderId,
    pub port: Option<u16>,
    pub command: String,
    pub process_start: Option<String>,
    pub cwd: String,
    pub owner_pid: u32,
    pub owner_start: Option<String>,
    pub host_id: Option<String>,
    pub started_at: String,
}

#[derive(Debug, Clone)]
pub struct UsageRow {
    pub thread_id: String,
    pub turn: i64,
    pub provider: ProviderId,
    pub model: Option<String>,
    pub usage: TurnUsage,
    pub cost_source: Option<crate::usage_pricing::CostSource>,
    pub created_at: String,
}

fn pending_resume_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingResumeRow> {
    let provider: String = row.get(2)?;
    Ok(PendingResumeRow {
        thread_id: row.get(0)?,
        turn: row.get(1)?,
        provider: ProviderKey::from_stored(&provider),
        prompt: row.get(3)?,
        due_at: row.get(4)?,
        reset_stamp: row.get(5)?,
        created_at: row.get(6)?,
    })
}

fn schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRow> {
    Ok(ScheduleRow {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        prompt: row.get(2)?,
        expression: row.get(3)?,
        next_run_at: row.get(4)?,
        last_run_at: row.get(5)?,
        created_at: row.get(6)?,
        enabled: row.get::<_, i64>(7)? != 0,
        claimed_at: row.get(8)?,
    })
}

fn schedule_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRunRow> {
    Ok(ScheduleRunRow {
        id: row.get(0)?,
        schedule_id: row.get(1)?,
        thread_id: row.get(2)?,
        trigger: row.get(3)?,
        status: row.get(4)?,
        fired_for: row.get(5)?,
        error: row.get(6)?,
        created_at: row.get(7)?,
    })
}

#[derive(Clone)]
enum ForkBoundary {
    Whole,
    Turn(i64),
    LatestReply,
    VerifiedLatestReply { cutoff: i64, identity: String },
    VerifiedWholeSessionCutoff { cutoff: i64, identity: String },
}

/// The cutoff a default fork resolved before a provider call, plus a digest
/// over the source history and provider session it names. The commit compares
/// the digest so a rewind that replaces answered turns is refused instead of
/// attaching a transcript to a provider copy of different history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkCutoff {
    pub turn: i64,
    pub identity: String,
}

/// The boundary a native fork transcript uses. A resolved cutoff carries the
/// identity to verify at commit; an explicit turn keeps its named cutoff.
#[derive(Debug, Clone, Copy)]
pub enum NativeForkCutoff<'a> {
    Resolved(&'a ForkCutoff),
    Turn(i64),
}

enum ForkAudit<'a> {
    None,
    Fixed(&'a NewAuditEvent),
    LatestReply(&'a dyn Fn(i64) -> Result<NewAuditEvent>),
}

pub struct NewThread {
    pub title: String,
    pub cwd: String,
    pub current_provider: ProviderId,
    /// The exact stored name. A configured agent sets this and leaves
    /// `current_provider` at the built-in fallback until the enum leaves the
    /// store.
    pub provider_key: Option<crate::types::ProviderKey>,
    pub current_model: Option<String>,
}

/// Keeps the tail of a live reply within the publish cap, on a character
/// boundary.
pub fn trim_live_text(text: &mut String) {
    if text.len() <= BatonStore::MAX_LIVE_TEXT_BYTES {
        return;
    }
    let mut start = text.len() - BatonStore::MAX_LIVE_TEXT_BYTES;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
}

pub(crate) fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Moves a clock start forward by the span it spent paused, so the elapsed
/// value is the same before and after a resume. Unreadable timestamps fall
/// back to the resume instant rather than counting unparseable time.
fn shift_start(started: &str, paused_at: &str, now: &str) -> String {
    let parsed = |value: &str| chrono::DateTime::parse_from_rfc3339(value).ok();
    match (parsed(started), parsed(paused_at), parsed(now)) {
        (Some(started), Some(paused_at), Some(now)) => {
            let shifted = started + (now - paused_at);
            shifted.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        }
        _ => now.to_string(),
    }
}

fn validate_goal(goal: Option<&str>) -> Result<Option<&str>> {
    if goal.is_some_and(|goal| goal.contains(['\r', '\n'])) {
        anyhow::bail!("a goal must be a single line");
    }
    Ok(goal)
}

pub(crate) const MAX_GOAL_CHECK_REASON_CHARS: usize = 4000;

fn normalize_goal_check_reason(reason: &str) -> Option<String> {
    let cleaned = crate::sanitize::strip_terminal_sequences(reason.trim());
    let cleaned = crate::sanitize::sanitize_terminal_text(cleaned.as_ref());
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(MAX_GOAL_CHECK_REASON_CHARS).collect();
    let bounded = bounded.trim_end();
    (!bounded.is_empty()).then(|| bounded.to_string())
}

fn code_unit_slice(text: &str, max_units: usize) -> &str {
    let mut units = 0;
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max_units {
            break;
        }
        units += width;
        end = index + ch.len_utf8();
    }
    &text[..end]
}

/// Matches the full objective or Orca's shortened label
/// `"<first 500 UTF-16 units>… [+N chars]"`.
fn goal_label_matches(label: &str, goal: &str) -> bool {
    if label == goal {
        return true;
    }
    let Some(rest) = label.strip_suffix(" chars]") else {
        return false;
    };
    let Some((shortened, count)) = rest.rsplit_once("… [+") else {
        return false;
    };
    let Ok(count) = count.parse::<usize>() else {
        return false;
    };
    let prefix = code_unit_slice(goal, 500);
    let total_units = goal.encode_utf16().count();
    let prefix_units = prefix.encode_utf16().count();
    prefix_units < total_units && count == total_units - prefix_units && shortened == prefix
}

/// Folds newlines to spaces so an objective supplied by an external source (an
/// ACP goal frame, an orchestration prompt) fits the single-line goal field.
pub fn single_line_goal(goal: &str) -> String {
    goal.replace(['\r', '\n'], " ")
}

fn goal_clock_transition(
    current_goal: Option<&str>,
    current_status: GoalStatus,
    current_started: Option<String>,
    current_paused_at: Option<String>,
    goal: Option<&str>,
    status: GoalStatus,
    now: &str,
) -> (GoalClock, bool) {
    let changed = current_goal != goal || (goal.is_some() && current_status != status);
    let frozen = status.freezes_clock();
    let current_frozen = current_status.freezes_clock();
    let clock = match goal {
        None => GoalClock::default(),
        Some(goal) => {
            let same_goal = current_goal == Some(goal);
            if !same_goal {
                GoalClock {
                    started_at: Some(now.to_string()),
                    paused_at: frozen.then(|| now.to_string()),
                }
            } else if current_frozen == frozen {
                GoalClock {
                    started_at: current_started,
                    paused_at: current_paused_at,
                }
            } else if frozen {
                GoalClock {
                    started_at: current_started.or_else(|| Some(now.to_string())),
                    paused_at: Some(now.to_string()),
                }
            } else {
                let started_at = match (current_started, current_paused_at) {
                    (Some(started), Some(paused_at)) => {
                        Some(shift_start(&started, &paused_at, now))
                    }
                    _ => Some(now.to_string()),
                };
                GoalClock {
                    started_at,
                    paused_at: None,
                }
            }
        }
    };
    (clock, changed)
}

/// One stored goal's lifecycle, clock, and check bookkeeping, read inside a
/// goal-changing transaction.
struct StoredGoalState {
    goal: Option<String>,
    paused: i64,
    status: String,
    started_at: Option<String>,
    paused_at: Option<String>,
    checks: i64,
    last_check: Option<String>,
}

fn stored_goal_state(write: &Connection, id: &str) -> Result<StoredGoalState> {
    write
        .query_row(
            "SELECT goal, goal_paused, goal_status, goal_started_at, goal_paused_at, goal_checks, goal_last_check FROM threads WHERE id = ?",
            params![id],
            |row| {
                Ok(StoredGoalState {
                    goal: row.get(0)?,
                    paused: row.get(1)?,
                    status: row.get(2)?,
                    started_at: row.get(3)?,
                    paused_at: row.get(4)?,
                    checks: row.get(5)?,
                    last_check: row.get(6)?,
                })
            },
        )
        .map_err(Into::into)
}

fn idempotency_cutoff() -> String {
    (chrono::Utc::now() - chrono::Duration::days(IDEMPOTENCY_RETENTION_DAYS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn store_home(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

pub const SCHEMA_VERSION: i64 = 44;
const SCHEMA_UPGRADE_STEP: &str = concat!(
    "Another Baton release upgraded this store. Check `baton --version`. If it is older, ",
    "upgrade with `brew upgrade billy-enrizky/baton/baton` or ",
    "`curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh`, ",
    "then reopen Baton. If it already shows the newer release, remove the older `baton` ",
    "earlier in PATH.",
);

fn schema_too_new(version: i64) -> anyhow::Error {
    anyhow::anyhow!(
        "schema_too_new: store schema {version}, this binary expects {SCHEMA_VERSION}. {SCHEMA_UPGRADE_STEP}"
    )
}

/// A claim is replayed for this long. After that, a retry starts a new turn
/// instead of holding store rows forever.
const IDEMPOTENCY_RETENTION_DAYS: i64 = 7;
/// The first schema with the `host_claim` table. A client can check ownership
/// only from this version on, before it runs any migration DDL.
const HOST_CLAIM_SCHEMA_VERSION: i64 = 2;

pub struct BatonStore {
    db: Connection,
    home: Option<PathBuf>,
    db_path: Option<PathBuf>,
    host_id: Option<String>,
}

pub(crate) struct WriteGuard<'a> {
    tx: Transaction<'a>,
    _lock: Option<crate::claim::WriteLock>,
}

impl Deref for WriteGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

impl WriteGuard<'_> {
    fn commit(self) -> Result<()> {
        self.tx.commit()?;
        Ok(())
    }
}

const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS threads (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  cwd TEXT NOT NULL,
  current_provider TEXT NOT NULL,
  current_model TEXT,
  model_explicit INTEGER NOT NULL DEFAULT 0,
  reasoning_effort TEXT,
  permission_mode TEXT NOT NULL DEFAULT 'default',
  goal TEXT,
  goal_paused INTEGER NOT NULL DEFAULT 0,
  goal_started_at TEXT,
  goal_paused_at TEXT,
  session_mode TEXT NOT NULL DEFAULT 'single',
  pinned INTEGER NOT NULL DEFAULT 0,
  pin_order_key TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS turns (
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  provider TEXT NOT NULL,
  model TEXT,
  profile TEXT,
  phase TEXT NOT NULL,
  error TEXT,
  provider_turn_id TEXT,
  started_at TEXT NOT NULL,
  ended_at TEXT,
  owner_pid INTEGER,
  owner_start TEXT,
  owner_grant_id TEXT,
  PRIMARY KEY (thread_id, turn)
);
CREATE TABLE IF NOT EXISTS provider_sessions (
  thread_id TEXT NOT NULL,
  provider TEXT NOT NULL,
  native_session_id TEXT NOT NULL,
  model TEXT,
  rollout_path TEXT,
  updated_at TEXT NOT NULL,
  covered_turn INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (thread_id, provider)
);
CREATE TABLE IF NOT EXISTS deleted_native_sessions (
  provider TEXT NOT NULL,
  native_session_id TEXT NOT NULL,
  deleted_at TEXT NOT NULL,
  PRIMARY KEY (provider, native_session_id)
);
CREATE TABLE IF NOT EXISTS thread_profiles (
  thread_id TEXT NOT NULL,
  provider TEXT NOT NULL,
  profile TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (thread_id, provider)
);
CREATE TABLE IF NOT EXISTS profile_cooldowns (
  provider TEXT NOT NULL,
  profile TEXT NOT NULL,
  until TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (provider, profile)
);
CREATE TABLE IF NOT EXISTS profile_sign_outs (
  provider TEXT NOT NULL,
  profile TEXT NOT NULL,
  signed_out_at TEXT NOT NULL,
  PRIMARY KEY (provider, profile)
);
CREATE TABLE IF NOT EXISTS live_replies (
  thread_id TEXT PRIMARY KEY,
  text TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  role TEXT NOT NULL,
  provider TEXT,
  model TEXT,
  text TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_thread_idx ON messages (thread_id, id);
CREATE TABLE IF NOT EXISTS review_notes (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  path TEXT NOT NULL,
  line INTEGER NOT NULL,
  added INTEGER NOT NULL,
  body TEXT NOT NULL,
  diff_fingerprint TEXT NOT NULL,
  created_at TEXT NOT NULL,
  sent_at TEXT
);
CREATE INDEX IF NOT EXISTS review_notes_thread_turn_idx ON review_notes (thread_id, turn, sent_at);
CREATE TABLE IF NOT EXISTS review_viewed (
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  path TEXT NOT NULL,
  diff_fingerprint TEXT NOT NULL,
  viewed_at TEXT NOT NULL,
  PRIMARY KEY (thread_id, turn, path)
);
CREATE TABLE IF NOT EXISTS queued_messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id TEXT NOT NULL,
  text TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS queued_messages_thread_idx ON queued_messages (thread_id, id);
CREATE TABLE IF NOT EXISTS queue_edit_drafts (
  thread_id TEXT PRIMARY KEY,
  queue_id INTEGER NOT NULL,
  body TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS subagents (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  provider TEXT NOT NULL,
  call_id TEXT,
  name TEXT NOT NULL,
  detail TEXT,
  status TEXT NOT NULL,
  started_at TEXT NOT NULL,
  finished_at TEXT
);
CREATE INDEX IF NOT EXISTS subagents_thread_turn_idx ON subagents (thread_id, turn, id);
CREATE TABLE IF NOT EXISTS prompt_history (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  cwd TEXT NOT NULL,
  text TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS prompt_history_cwd_idx ON prompt_history (cwd, id);
CREATE TABLE IF NOT EXISTS memories (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope TEXT NOT NULL,
  cwd TEXT NOT NULL,
  text TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(scope, cwd, text)
);
CREATE INDEX IF NOT EXISTS memories_scope_cwd_idx ON memories (scope, cwd, id);
CREATE TABLE IF NOT EXISTS memory_import_approvals (
  project_root TEXT PRIMARY KEY,
  decision TEXT NOT NULL CHECK (decision IN ('approved', 'declined')),
  decided_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS recent_files (
  project_path TEXT NOT NULL,
  path TEXT NOT NULL,
  picked_at TEXT NOT NULL,
  seq INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (project_path, path)
);
CREATE INDEX IF NOT EXISTS recent_files_project_idx ON recent_files (project_path, seq DESC);
CREATE TABLE IF NOT EXISTS projects (
  root TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  added_at TEXT NOT NULL,
  last_opened_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS project_trust (
  root TEXT PRIMARY KEY,
  config_sha256 TEXT NOT NULL,
  trusted_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_terminal_trust (
  root TEXT PRIMARY KEY,
  config_sha256 TEXT NOT NULL,
  trusted_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS trust_requests (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project TEXT NOT NULL,
  config_sha256 TEXT NOT NULL,
  grant_id TEXT NOT NULL,
  actor TEXT NOT NULL,
  requested_at TEXT NOT NULL,
  status TEXT NOT NULL,
  decided_at TEXT,
  decided_by TEXT
);

CREATE TABLE IF NOT EXISTS project_disabled_skills (
  project_root TEXT NOT NULL,
  name TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (project_root, name)
);

CREATE TABLE IF NOT EXISTS notifications (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  message TEXT NOT NULL,
  created_at TEXT NOT NULL,
  read_at TEXT
);
CREATE INDEX IF NOT EXISTS notifications_thread_idx ON notifications (thread_id, read_at);
CREATE TABLE IF NOT EXISTS side_chats (
  thread_id TEXT PRIMARY KEY,
  source_thread_id TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS checkpoints (
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  git_ref TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (thread_id, turn)
);
CREATE TABLE IF NOT EXISTS native_rewinds (
  thread_id TEXT PRIMARY KEY,
  provider TEXT NOT NULL,
  turn INTEGER NOT NULL,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS usage (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  provider TEXT NOT NULL,
  model TEXT,
  input_tokens INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  cache_read_tokens INTEGER NOT NULL,
  cache_creation_tokens INTEGER NOT NULL,
  cost_usd REAL,
  cost_source TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS usage_thread_idx ON usage (thread_id, id);
CREATE TABLE IF NOT EXISTS provider_processes (
  pid INTEGER PRIMARY KEY,
  provider TEXT NOT NULL,
  port INTEGER,
  command TEXT NOT NULL,
  process_start TEXT,
  cwd TEXT NOT NULL,
  owner_pid INTEGER NOT NULL,
  owner_start TEXT,
  host_id TEXT,
  started_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS orchestration_runs (
  id TEXT PRIMARY KEY,
  goal TEXT NOT NULL,
  coordinator_provider TEXT NOT NULL,
  coordinator_model TEXT NOT NULL,
  summary TEXT,
  plan_json TEXT NOT NULL,
  status TEXT NOT NULL,
  dirty_source INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  finished_at TEXT,
  archived_at TEXT,
  owner_pid INTEGER,
  owner_start TEXT
);
CREATE TABLE IF NOT EXISTS orchestration_tasks (
  id TEXT PRIMARY KEY,
  run_id TEXT NOT NULL,
  position INTEGER NOT NULL DEFAULT 0,
  title TEXT NOT NULL,
  provider TEXT NOT NULL,
  model TEXT NOT NULL,
  prompt TEXT NOT NULL,
  worktree_path TEXT,
  branch TEXT,
  commit_sha TEXT,
  thread_id TEXT,
  status TEXT NOT NULL,
  text TEXT,
  error TEXT,
  created_at TEXT NOT NULL,
  finished_at TEXT,
  merged_at TEXT,
  pr_url TEXT,
  snapshot_base TEXT,
  snapshot_tree TEXT,
  reasoning_effort TEXT,
  keep_open INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS orchestration_tasks_run_idx ON orchestration_tasks (run_id, created_at);
CREATE TABLE IF NOT EXISTS plans (
  thread_id TEXT NOT NULL,
  provider TEXT NOT NULL,
  plan_id TEXT,
  turn_id TEXT,
  entries TEXT NOT NULL,
  explanation TEXT,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (thread_id, provider)
);
CREATE TABLE IF NOT EXISTS provider_rate_limits (
  provider TEXT NOT NULL,
  info TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  codex_profile_digest TEXT NOT NULL DEFAULT '',
  profile TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (provider, profile, codex_profile_digest)
);
CREATE TABLE IF NOT EXISTS idempotent_requests (
  key TEXT PRIMARY KEY CHECK (length(key) > 0),
  operation TEXT NOT NULL CHECK (length(operation) > 0),
  thread_id TEXT NOT NULL,
  response TEXT NOT NULL CHECK (length(response) > 0),
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idempotent_requests_created_idx
  ON idempotent_requests (created_at);
CREATE TABLE IF NOT EXISTS grants (
  grant_id TEXT PRIMARY KEY,
  installation_id TEXT NOT NULL,
  secret_hash TEXT NOT NULL,
  scopes TEXT NOT NULL,
  permission_ceiling TEXT NOT NULL,
  project_allowlist TEXT NOT NULL,
  issued_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  revoked_at TEXT,
  label TEXT
);
CREATE TABLE IF NOT EXISTS browser_tab_grants (
  origin TEXT PRIMARY KEY,
  created_at TEXT NOT NULL,
  revoked_at TEXT
);
CREATE TABLE IF NOT EXISTS browser_tab_actions (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  result TEXT,
  undo_payload TEXT,
  created_at TEXT NOT NULL,
  completed_at TEXT,
  undone_at TEXT
);
CREATE TABLE IF NOT EXISTS audit_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  actor TEXT NOT NULL CHECK (length(actor) > 0),
  environment TEXT NOT NULL CHECK (length(environment) > 0),
  target TEXT CHECK (target IS NULL OR length(target) > 0),
  thread_id TEXT,
  action TEXT NOT NULL CHECK (length(action) > 0),
  scope TEXT NOT NULL CHECK (length(scope) > 0),
  confirmation TEXT NOT NULL CHECK (length(confirmation) > 0),
  payload_digest TEXT NOT NULL CHECK (length(payload_digest) = 64),
  result TEXT NOT NULL CHECK (length(result) > 0),
  created_at TEXT NOT NULL CHECK (length(created_at) > 0),
  retention TEXT NOT NULL CHECK (length(retention) > 0),
  metadata TEXT
);
CREATE TRIGGER IF NOT EXISTS audit_events_no_update
BEFORE UPDATE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events_append_only');
END;
CREATE TRIGGER IF NOT EXISTS audit_events_no_delete
BEFORE DELETE ON audit_events
BEGIN
  SELECT RAISE(ABORT, 'audit_events_append_only');
END;
CREATE TABLE IF NOT EXISTS schedules (
  id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL,
  prompt TEXT NOT NULL,
  expression TEXT NOT NULL,
  next_run_at TEXT NOT NULL,
  last_run_at TEXT,
  created_at TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  claimed_at TEXT
);
CREATE INDEX IF NOT EXISTS schedules_next_run_idx ON schedules (enabled, next_run_at);
CREATE TABLE IF NOT EXISTS schedule_runs (
  id TEXT PRIMARY KEY,
  schedule_id TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  trigger TEXT NOT NULL,
  status TEXT NOT NULL,
  fired_for TEXT,
  error TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS schedule_runs_schedule_idx ON schedule_runs (schedule_id, created_at);
CREATE TABLE IF NOT EXISTS pending_resumes (
  thread_id TEXT PRIMARY KEY,
  turn INTEGER NOT NULL,
  provider TEXT NOT NULL CHECK (length(provider) > 0),
  prompt TEXT NOT NULL CHECK (length(prompt) > 0),
  due_at INTEGER NOT NULL,
  reset_stamp INTEGER NOT NULL,
  created_at TEXT NOT NULL CHECK (length(created_at) > 0)
);
CREATE INDEX IF NOT EXISTS pending_resumes_due_idx ON pending_resumes (due_at);
CREATE TABLE IF NOT EXISTS host_claim (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  host_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('serve')),
  installation_id TEXT NOT NULL,
  pid INTEGER NOT NULL,
  process_start TEXT NOT NULL,
  claimed_at TEXT NOT NULL,
  heartbeat_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS slash_history (
  command TEXT PRIMARY KEY,
  uses INTEGER NOT NULL,
  seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS slash_history_recent_idx ON slash_history (seq DESC);
CREATE TABLE IF NOT EXISTS turn_auto_continuations (
  thread_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (thread_id, turn)
);
CREATE TABLE IF NOT EXISTS schema_seal (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  seal_version INTEGER NOT NULL,
  schema_version INTEGER NOT NULL
);
"#;

/// One schema path for on-disk and in-memory stores. A test store that skips a
/// migration drifts from production, which hides exactly the bugs these tests
/// are meant to catch.
/// A current-version store must have every table and every column the
/// migration path can add. Preparing this no-row query resolves all names, so
/// a missing table or a repair interrupted between `CREATE TABLE` and
/// `ensure_column` fails the check and falls back to the full migration.
const SCHEMA_COMPLETENESS_SQL: &str = "\
SELECT
    threads.permission_mode,
    threads.reasoning_effort,
    threads.model_explicit,
    threads.goal,
    threads.goal_paused,
    threads.goal_status,
    threads.goal_started_at,
    threads.goal_paused_at,
    threads.goal_checks,
    threads.goal_last_check,
    threads.session_mode,
    threads.pinned,
    threads.pin_order_key,
    threads.snoozed_at,
    threads.snoozed_until,
    threads.archived_at,
    threads.project_root,
    threads.role,
    threads.context_window,
    threads.context_used,
    threads.context_model,
    provider_sessions.covered_turn,
    provider_sessions.profile,
    provider_sessions.codex_profile,
    provider_sessions.codex_profile_digest,
    deleted_native_sessions.native_session_id,
    provider_processes.process_start,
    turns.owner_grant_id,
    turns.profile,
    turns.owner_pid,
    turns.owner_start,
    recent_files.seq,
    projects.root,
    project_trust.root,
    project_terminal_trust.root,
    orchestration_tasks.commit_sha,
    orchestration_tasks.merged_at,
    orchestration_tasks.position,
    orchestration_tasks.pr_url,
    orchestration_tasks.review_status,
    orchestration_tasks.review_text,
    orchestration_tasks.reviewed_at,
    orchestration_tasks.snapshot_base,
    orchestration_tasks.snapshot_tree,
    orchestration_tasks.reasoning_effort,
    orchestration_tasks.keep_open,
    orchestration_runs.dirty_source,
    orchestration_runs.archived_at,
    orchestration_runs.owner_pid,
    orchestration_runs.owner_start,
    provider_processes.owner_start,
    provider_processes.host_id,
    audit_events.target,
    audit_events.metadata,
    profile_cooldowns.provider,
    profile_cooldowns.profile,
    profile_cooldowns.until,
    profile_cooldowns.updated_at,
    profile_cooldowns.codex_profile_digest,
    profile_sign_outs.provider,
    profile_sign_outs.profile,
    profile_sign_outs.signed_out_at,
    profile_sign_outs.codex_profile_digest,
    provider_rate_limits.codex_profile_digest,
    provider_rate_limits.profile,
    live_replies.thread_id,
    live_replies.text,
    live_replies.updated_at,
    queue_edit_drafts.thread_id,
    queue_edit_drafts.queue_id,
    queue_edit_drafts.body,
    queue_edit_drafts.updated_at,
    subagents.effort,
    schedules.claimed_at,
    schedule_runs.id,
    browser_tab_grants.origin,
    browser_tab_actions.id,
    usage.cost_source,
    schema_seal.seal_version,
    schema_seal.schema_version
FROM threads, turns, provider_sessions, deleted_native_sessions, thread_profiles, messages, review_notes, queued_messages, queue_edit_drafts, subagents, prompt_history, memories, recent_files, projects, project_trust, project_terminal_trust, side_chats, checkpoints, native_rewinds, usage, provider_processes, orchestration_runs, orchestration_tasks, plans, provider_rate_limits, idempotent_requests, grants, audit_events, schedules, schedule_runs, host_claim, slash_history, profile_cooldowns, profile_sign_outs, live_replies, browser_tab_grants, browser_tab_actions, schema_seal
WHERE 0";

fn schema_is_complete(db: &Connection) -> bool {
    db.prepare(SCHEMA_COMPLETENESS_SQL).is_ok()
}

/// A sealed store passed the completeness probe at the current schema version
/// and no DDL has run since. Preparing the completeness query resolves every
/// table and column name, which costs about as much as the rest of an open;
/// the seal is one small row and the schema cookie SQLite already keeps in the
/// database header. Any DDL, from this binary or another, bumps the cookie and
/// makes the seal stale, so the next open probes again.
fn schema_is_sealed(db: &Connection) -> bool {
    let seal = db
        .query_row(
            "SELECT seal_version, schema_version FROM schema_seal WHERE singleton = 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional();
    let Ok(Some((seal_version, sealed_schema))) = seal else {
        return false;
    };
    if seal_version != SCHEMA_VERSION {
        return false;
    }
    matches!(
        db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0)),
        Ok(schema_version) if schema_version == sealed_schema
    )
}

fn write_schema_seal(db: &Connection) -> Result<()> {
    let schema_version: i64 = db.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    db.execute(
        "INSERT INTO schema_seal (singleton, seal_version, schema_version) VALUES (1, ?1, ?2)
         ON CONFLICT(singleton) DO UPDATE SET seal_version = excluded.seal_version, schema_version = excluded.schema_version",
        params![SCHEMA_VERSION, schema_version],
    )?;
    Ok(())
}

/// The columns the completeness probe names, so a store that fails the probe
/// says which columns are missing instead of failing a later statement.
const REQUIRED_COLUMNS: &[(&str, &str)] = &[
    ("threads", "permission_mode"),
    ("threads", "reasoning_effort"),
    ("threads", "model_explicit"),
    ("threads", "goal"),
    ("threads", "goal_paused"),
    ("threads", "goal_status"),
    ("threads", "goal_checks"),
    ("threads", "goal_last_check"),
    ("threads", "session_mode"),
    ("threads", "pinned"),
    ("threads", "pin_order_key"),
    ("threads", "snoozed_at"),
    ("threads", "snoozed_until"),
    ("threads", "archived_at"),
    ("threads", "project_root"),
    ("threads", "context_window"),
    ("threads", "context_used"),
    ("threads", "context_model"),
    ("provider_sessions", "covered_turn"),
    ("provider_sessions", "profile"),
    ("provider_sessions", "codex_profile"),
    ("provider_sessions", "codex_profile_digest"),
    ("deleted_native_sessions", "native_session_id"),
    ("provider_processes", "process_start"),
    ("turns", "owner_grant_id"),
    ("turns", "profile"),
    ("turns", "owner_pid"),
    ("turns", "owner_start"),
    ("recent_files", "seq"),
    ("projects", "root"),
    ("project_trust", "root"),
    ("project_terminal_trust", "root"),
    ("trust_requests", "id"),
    ("trust_requests", "status"),
    ("orchestration_tasks", "commit_sha"),
    ("orchestration_tasks", "merged_at"),
    ("orchestration_tasks", "position"),
    ("orchestration_tasks", "pr_url"),
    ("orchestration_tasks", "review_status"),
    ("orchestration_tasks", "review_text"),
    ("orchestration_tasks", "reviewed_at"),
    ("orchestration_tasks", "snapshot_base"),
    ("orchestration_tasks", "snapshot_tree"),
    ("orchestration_tasks", "reasoning_effort"),
    ("orchestration_tasks", "keep_open"),
    ("orchestration_runs", "dirty_source"),
    ("orchestration_runs", "archived_at"),
    ("orchestration_runs", "owner_pid"),
    ("orchestration_runs", "owner_start"),
    ("provider_processes", "owner_start"),
    ("provider_processes", "host_id"),
    ("audit_events", "target"),
    ("audit_events", "metadata"),
    ("pending_resumes", "thread_id"),
    ("turn_auto_continuations", "created_at"),
    ("threads", "role"),
    ("profile_cooldowns", "provider"),
    ("profile_cooldowns", "profile"),
    ("profile_cooldowns", "until"),
    ("profile_cooldowns", "updated_at"),
    ("profile_cooldowns", "codex_profile_digest"),
    ("profile_sign_outs", "provider"),
    ("profile_sign_outs", "profile"),
    ("profile_sign_outs", "signed_out_at"),
    ("profile_sign_outs", "codex_profile_digest"),
    ("provider_rate_limits", "codex_profile_digest"),
    ("provider_rate_limits", "profile"),
    ("live_replies", "thread_id"),
    ("live_replies", "text"),
    ("live_replies", "updated_at"),
    ("subagents", "effort"),
    ("schedules", "claimed_at"),
    ("browser_tab_grants", "origin"),
    ("browser_tab_actions", "id"),
    ("usage", "cost_source"),
    ("schema_seal", "seal_version"),
    ("schema_seal", "schema_version"),
];

/// Names every required column that is absent. Only called when the fast probe
/// fails, so a healthy open pays a single query.
fn schema_gaps(db: &Connection) -> Vec<String> {
    let mut gaps = Vec::new();
    for (table, column) in REQUIRED_COLUMNS {
        let found = db
            .query_row(
                "SELECT 1 FROM pragma_table_info(?) WHERE name = ?",
                params![table, column],
                |_| Ok(()),
            )
            .optional();
        if !matches!(found, Ok(Some(()))) {
            gaps.push(format!("{table}.{column}"));
        }
    }
    gaps
}

/// Rebuilds `provider_rate_limits` with one row per provider binding. A
/// schema-40 row has no recorded Baton profile, so it cannot be attributed
/// safely and is dropped until the next live refresh repopulates it.
fn migrate_rate_limits_by_binding(db: &Connection) -> Result<()> {
    let mut statement = db.prepare("PRAGMA table_info(provider_rate_limits)")?;
    let columns = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, i64>(5)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut primary_key = columns
        .iter()
        .filter(|(_, pk)| *pk > 0)
        .map(|(name, pk)| (*pk, name.as_str()))
        .collect::<Vec<_>>();
    primary_key.sort_by_key(|(pk, _)| *pk);
    let primary_names = primary_key
        .into_iter()
        .map(|(_, name)| name)
        .collect::<Vec<_>>();
    if primary_names == ["provider", "profile", "codex_profile_digest"] {
        return Ok(());
    }
    let has_profile = columns.iter().any(|(name, _)| name == "profile");
    let copy = if has_profile {
        "INSERT INTO provider_rate_limits_migrated (provider, info, updated_at, codex_profile_digest, profile)
         SELECT provider, info, updated_at, COALESCE(codex_profile_digest, ''), profile
         FROM provider_rate_limits
         WHERE profile IS NOT NULL;"
    } else {
        ""
    };
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "CREATE TABLE provider_rate_limits_migrated (
           provider TEXT NOT NULL,
           info TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           codex_profile_digest TEXT NOT NULL DEFAULT '',
           profile TEXT NOT NULL DEFAULT '',
           PRIMARY KEY (provider, profile, codex_profile_digest)
         );
         {copy}
         DROP TABLE provider_rate_limits;
         ALTER TABLE provider_rate_limits_migrated RENAME TO provider_rate_limits;"
    ))?;
    tx.commit()?;
    Ok(())
}

fn apply_schema(db: &Connection) -> Result<()> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == SCHEMA_VERSION && schema_is_sealed(db) {
        backfill_pin_order_keys(db)?;
        return Ok(());
    }
    if version == SCHEMA_VERSION && schema_is_complete(db) {
        migrate_rate_limits_by_binding(db)?;
        backfill_pin_order_keys(db)?;
        ensure_audit_index(db)?;
        write_schema_seal(db)?;
        return Ok(());
    }
    if version > SCHEMA_VERSION {
        return Err(schema_too_new(version));
    }
    db.execute_batch(MIGRATIONS)?;
    migrate_thread_model_nullable(db)?;
    ensure_thread_columns(db)?;
    ensure_column(
        db,
        "provider_sessions",
        "covered_turn",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(db, "provider_sessions", "profile", "TEXT")?;
    ensure_column(db, "provider_sessions", "codex_profile", "TEXT")?;
    ensure_column(db, "provider_sessions", "codex_profile_digest", "TEXT")?;
    ensure_column(db, "profile_cooldowns", "codex_profile_digest", "TEXT")?;
    ensure_column(db, "profile_sign_outs", "codex_profile_digest", "TEXT")?;
    ensure_column(db, "provider_rate_limits", "codex_profile_digest", "TEXT")?;
    ensure_column(db, "provider_rate_limits", "profile", "TEXT")?;
    migrate_rate_limits_by_binding(db)?;
    ensure_column(db, "provider_processes", "process_start", "TEXT")?;
    ensure_column(db, "threads", "role", "TEXT")?;
    ensure_column(
        db,
        "threads",
        "model_explicit",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(db, "turns", "owner_grant_id", "TEXT")?;
    ensure_column(db, "turns", "profile", "TEXT")?;
    ensure_column(db, "turns", "owner_pid", "INTEGER")?;
    ensure_column(db, "turns", "owner_start", "TEXT")?;
    ensure_column(db, "recent_files", "seq", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(db, "orchestration_tasks", "commit_sha", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "merged_at", "TEXT")?;
    ensure_column(
        db,
        "orchestration_tasks",
        "position",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(db, "orchestration_tasks", "pr_url", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "review_status", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "review_text", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "reviewed_at", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "snapshot_base", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "snapshot_tree", "TEXT")?;
    ensure_column(db, "orchestration_tasks", "reasoning_effort", "TEXT")?;
    ensure_column(
        db,
        "orchestration_tasks",
        "keep_open",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        db,
        "orchestration_runs",
        "dirty_source",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(db, "orchestration_runs", "archived_at", "TEXT")?;
    ensure_column(db, "orchestration_runs", "owner_pid", "INTEGER")?;
    ensure_column(db, "orchestration_runs", "owner_start", "TEXT")?;
    ensure_column(db, "provider_processes", "owner_start", "TEXT")?;
    ensure_column(db, "provider_processes", "host_id", "TEXT")?;
    ensure_column(db, "audit_events", "target", "TEXT")?;
    ensure_column(db, "audit_events", "metadata", "TEXT")?;
    ensure_column(db, "subagents", "effort", "TEXT")?;
    ensure_column(db, "schedules", "claimed_at", "TEXT")?;
    ensure_column(db, "usage", "cost_source", "TEXT")?;
    if !schema_is_complete(db) {
        let gaps = schema_gaps(db);
        let named = if gaps.is_empty() {
            "the probe names a table or column this list does not".to_string()
        } else {
            gaps.join(", ")
        };
        anyhow::bail!("schema_incomplete: this store still lacks {named} after migration");
    }
    db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    ensure_audit_index(db)?;
    write_schema_seal(db)?;
    Ok(())
}

fn ensure_audit_index(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS audit_events_action_result_created_at_idx ON audit_events (action, result, created_at);",
    )?;
    Ok(())
}

fn ensure_column(db: &Connection, table: &str, column: &str, definition: &str) -> Result<()> {
    let exists = db
        .query_row(
            "SELECT 1 FROM pragma_table_info(?) WHERE name = ?",
            params![table, column],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        db.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )?;
    }
    Ok(())
}

fn ensure_thread_columns(db: &Connection) -> Result<()> {
    ensure_column(
        db,
        "threads",
        "permission_mode",
        "TEXT NOT NULL DEFAULT 'default'",
    )?;
    ensure_column(db, "threads", "reasoning_effort", "TEXT")?;
    ensure_column(db, "threads", "goal", "TEXT")?;
    ensure_column(db, "threads", "goal_paused", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(
        db,
        "threads",
        "goal_status",
        "TEXT NOT NULL DEFAULT 'active'",
    )?;
    // Not guarded on the column being new: an upgrade interrupted between the
    // ALTER and this repair leaves goal_paused set over the active default.
    db.execute(
        "UPDATE threads SET goal_status = 'paused' WHERE goal_paused != 0 AND goal_status = 'active'",
        [],
    )?;
    ensure_column(db, "threads", "goal_started_at", "TEXT")?;
    ensure_column(db, "threads", "goal_paused_at", "TEXT")?;
    ensure_column(db, "threads", "goal_checks", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(db, "threads", "goal_last_check", "TEXT")?;
    ensure_column(
        db,
        "threads",
        "session_mode",
        "TEXT NOT NULL DEFAULT 'single'",
    )?;
    ensure_column(db, "threads", "pinned", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(db, "threads", "pin_order_key", "TEXT")?;
    ensure_column(db, "threads", "snoozed_at", "TEXT")?;
    ensure_column(db, "threads", "snoozed_until", "TEXT")?;
    ensure_column(db, "threads", "archived_at", "TEXT")?;
    ensure_column(db, "threads", "project_root", "TEXT")?;
    ensure_column(db, "threads", "context_window", "INTEGER")?;
    ensure_column(db, "threads", "context_used", "INTEGER")?;
    ensure_column(db, "threads", "context_model", "TEXT")?;
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS threads_pin_order_idx ON threads(pin_order_key DESC) WHERE pin_order_key IS NOT NULL;
         CREATE INDEX IF NOT EXISTS threads_pin_backfill_idx ON threads(updated_at) WHERE pinned = 1 AND (pin_order_key IS NULL OR pin_order_key = '');",
    )?;
    backfill_thread_project_roots(db)?;
    backfill_pin_order_keys(db)
}

/// Fills the project identity for threads written before the column existed.
/// Distinct working directories are resolved once, and a missing directory is
/// left NULL because its identity cannot be recovered.
fn backfill_thread_project_roots(db: &Connection) -> Result<()> {
    let rows = {
        let mut statement = db.prepare("SELECT id, cwd FROM threads WHERE project_root IS NULL")?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    if rows.is_empty() {
        return Ok(());
    }
    let mut roots: HashMap<String, Option<String>> = HashMap::new();
    let tx = db.unchecked_transaction()?;
    for (id, cwd) in rows {
        let root = roots
            .entry(cwd.clone())
            .or_insert_with(|| {
                crate::worktree::project_identity_root(Path::new(&cwd))
                    .map(|path| path.to_string_lossy().to_string())
                    .or_else(|| Path::new(&cwd).is_dir().then(|| cwd.clone()))
            })
            .clone();
        if let Some(root) = root {
            tx.execute(
                "UPDATE threads SET project_root = ? WHERE id = ? AND project_root IS NULL",
                params![root, id],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn path_candidates(cwd: &Path) -> Vec<std::path::PathBuf> {
    let mut candidates = vec![cwd.to_path_buf()];
    if let Ok(canonical) = cwd.canonicalize() {
        if canonical != cwd {
            candidates.push(canonical);
        }
    }
    if let Ok(target) = cwd.read_link() {
        let target = if target.is_absolute() {
            target
        } else {
            cwd.parent().unwrap_or(Path::new(".")).join(target)
        };
        if !candidates.contains(&target) {
            candidates.push(target);
        }
    }
    candidates
}

fn parse_pin_order_key(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn format_pin_order_key(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn truncate_to_microseconds(value: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(value.timestamp_micros()).unwrap_or(value)
}

fn next_pin_order_key_from(now: DateTime<Utc>, max: Option<DateTime<Utc>>) -> String {
    let now = truncate_to_microseconds(now);
    let next = match max {
        Some(max) if now <= max => max + Duration::microseconds(1),
        _ => now,
    };
    format_pin_order_key(next)
}

fn backfill_pin_order_keys(db: &Connection) -> Result<()> {
    let needs_repair: Option<i64> = db
        .query_row(
            "SELECT 1 FROM threads WHERE pinned = 1 AND (pin_order_key IS NULL OR pin_order_key = '') LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if needs_repair.is_none() {
        return Ok(());
    }
    let transaction = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let max: Option<String> = transaction.query_row(
        "SELECT MAX(pin_order_key) FROM threads WHERE pin_order_key IS NOT NULL",
        [],
        |row| row.get(0),
    )?;
    let mut last = max.as_deref().and_then(parse_pin_order_key);
    let missing = {
        let mut statement = transaction.prepare(
            "SELECT id, updated_at, created_at FROM threads WHERE pinned = 1 AND (pin_order_key IS NULL OR pin_order_key = '') ORDER BY updated_at ASC, rowid ASC",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    for (id, updated_at, created_at) in missing {
        let base = match parse_pin_order_key(&updated_at) {
            Some(value) => truncate_to_microseconds(value),
            None => last
                .map(truncate_to_microseconds)
                .or_else(|| parse_pin_order_key(&created_at).map(truncate_to_microseconds))
                .unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap_or_else(Utc::now)),
        };
        let normalized_last = last.map(truncate_to_microseconds);
        let key = match normalized_last {
            Some(last) if base <= last => last + Duration::microseconds(1),
            _ => base,
        };
        let changed = transaction.execute(
            "UPDATE threads SET pin_order_key = ? WHERE id = ?",
            params![format_pin_order_key(key), id],
        )?;
        if changed != 1 {
            anyhow::bail!("thread {id} not found while backfilling pin order");
        }
        last = Some(key);
    }
    transaction.commit()?;
    Ok(())
}

fn migrate_thread_model_nullable(db: &Connection) -> Result<()> {
    let not_null: Option<i64> = db
        .query_row(
            r#"SELECT "notnull" FROM pragma_table_info('threads') WHERE name = 'current_model'"#,
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(1) = not_null {
        db.execute_batch(
            r#"
            CREATE TABLE threads_migrated (
              id TEXT PRIMARY KEY,
              title TEXT NOT NULL,
              cwd TEXT NOT NULL,
              current_provider TEXT NOT NULL,
              current_model TEXT,
              permission_mode TEXT NOT NULL DEFAULT 'default',
              goal TEXT,
              goal_paused INTEGER NOT NULL DEFAULT 0,
              pinned INTEGER NOT NULL DEFAULT 0,
              pin_order_key TEXT,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            INSERT INTO threads_migrated (id, title, cwd, current_provider, current_model, permission_mode, goal, goal_paused, pinned, pin_order_key, created_at, updated_at)
              SELECT id, title, cwd, current_provider,
                CASE WHEN current_model IN ('gpt-6.1-sol', 'claude-sonnet-4-5') THEN NULL ELSE current_model END,
                'default', NULL, 0, 0, NULL, created_at, updated_at
              FROM threads;
            DROP TABLE threads;
            ALTER TABLE threads_migrated RENAME TO threads;
            "#,
        )?;
    }
    Ok(())
}

fn map_review_note(row: &rusqlite::Row) -> rusqlite::Result<ReviewNoteRow> {
    Ok(ReviewNoteRow {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        turn: row.get(2)?,
        path: row.get(3)?,
        line: row.get::<_, i64>(4)?.max(0) as usize,
        added: row.get::<_, i64>(5)? != 0,
        body: row.get(6)?,
        diff_fingerprint: row.get(7)?,
        created_at: row.get(8)?,
        sent_at: row.get(9)?,
    })
}

fn map_thread(row: &rusqlite::Row) -> rusqlite::Result<ThreadRow> {
    let provider: String = row.get(3)?;
    let permission_mode: String = row.get(7)?;
    let session_mode: String = row.get(10)?;
    Ok(ThreadRow {
        id: row.get(0)?,
        title: row.get(1)?,
        cwd: row.get(2)?,
        provider_key: crate::types::ProviderKey::from_stored(&provider),
        current_provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Claude),
        current_model: row.get(4)?,
        model_explicit: row.get::<_, i64>(21)? != 0,
        reasoning_effort: row.get(11)?,
        permission_mode: PermissionMode::parse(&permission_mode).unwrap_or(PermissionMode::Default),
        goal: row.get(8)?,
        goal_paused: row.get::<_, i64>(9)? != 0,
        goal_status: GoalStatus::parse(&row.get::<_, String>(22)?).unwrap_or_default(),
        session_mode: SessionMode::parse(&session_mode).unwrap_or(SessionMode::Single),
        pinned: row.get::<_, i64>(12)? != 0,
        pin_order_key: row.get(13)?,
        snoozed_at: row.get(14)?,
        snoozed_until: row.get(15)?,
        archived_at: row.get(16)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        project_root: row.get(17)?,
        role: row.get(18)?,
        goal_started_at: row.get(19)?,
        goal_paused_at: row.get(20)?,
        goal_checks: row.get(23)?,
        goal_last_check: row.get(24)?,
    })
}

fn map_orchestration_run(row: &rusqlite::Row) -> rusqlite::Result<OrchestrationRunRow> {
    let provider: String = row.get(2)?;
    Ok(OrchestrationRunRow {
        id: row.get(0)?,
        goal: row.get(1)?,
        coordinator_provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Codex),
        coordinator_model: row.get(3)?,
        summary: row.get(4)?,
        plan_json: row.get(5)?,
        status: row.get(6)?,
        dirty_source: row.get::<_, i64>(7)? != 0,
        created_at: row.get(8)?,
        finished_at: row.get(9)?,
        archived_at: row.get(10)?,
        owner_pid: row.get(11)?,
        owner_start: row.get(12)?,
    })
}

fn map_orchestration_task(row: &rusqlite::Row) -> rusqlite::Result<OrchestrationTaskRow> {
    let provider: String = row.get(4)?;
    Ok(OrchestrationTaskRow {
        id: row.get(0)?,
        run_id: row.get(1)?,
        position: row.get(2)?,
        title: row.get(3)?,
        provider: crate::types::ProviderKey::from_stored(&provider),
        model: row.get(5)?,
        prompt: row.get(6)?,
        worktree_path: row.get(7)?,
        branch: row.get(8)?,
        commit_sha: row.get(9)?,
        thread_id: row.get(10)?,
        status: row.get(11)?,
        text: row.get(12)?,
        error: row.get(13)?,
        review_status: row.get(14)?,
        review_text: row.get(15)?,
        reviewed_at: row.get(16)?,
        created_at: row.get(17)?,
        finished_at: row.get(18)?,
        merged_at: row.get(19)?,
        pr_url: row.get(20)?,
        snapshot_base: row.get(21)?,
        snapshot_tree: row.get(22)?,
        reasoning_effort: row.get(23)?,
        keep_open: row.get::<_, i64>(24)? != 0,
    })
}

const THREAD_COLUMNS: &str = "id, title, cwd, current_provider, current_model, created_at, updated_at, permission_mode, goal, goal_paused, session_mode, reasoning_effort, pinned, pin_order_key, snoozed_at, snoozed_until, archived_at, project_root, role, goal_started_at, goal_paused_at, model_explicit, goal_status, goal_checks, goal_last_check";

/// The same list with table aliases, for queries that join another table.
/// Keep the order identical to `THREAD_COLUMNS`: `map_thread` reads positions.
const THREAD_COLUMNS_ALIASED: &str = "t.id, t.title, t.cwd, t.current_provider, t.current_model, t.created_at, t.updated_at, t.permission_mode, t.goal, t.goal_paused, t.session_mode, t.reasoning_effort, t.pinned, t.pin_order_key, t.snoozed_at, t.snoozed_until, t.archived_at, t.project_root, t.role, t.goal_started_at, t.goal_paused_at, t.model_explicit, t.goal_status, t.goal_checks, t.goal_last_check";

/// Per-project prompt history cap, Claude Code style.
pub const PROMPT_HISTORY_LIMIT: i64 = 100;

fn trust_request_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrustRequestRow> {
    Ok(TrustRequestRow {
        id: row.get(0)?,
        project: row.get(1)?,
        config_sha256: row.get(2)?,
        grant_id: row.get(3)?,
        actor: row.get(4)?,
        requested_at: row.get(5)?,
        status: row.get(6)?,
        decided_at: row.get(7)?,
        decided_by: row.get(8)?,
    })
}

fn trust_request_row(connection: &Connection, id: i64) -> Result<TrustRequestRow> {
    connection
        .query_row(
            "SELECT id, project, config_sha256, grant_id, actor, requested_at, status, decided_at, decided_by FROM trust_requests WHERE id = ?",
            params![id],
            trust_request_from_row,
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("trust request {id} not found"))
}

fn register_search_functions(db: &Connection) -> Result<()> {
    db.create_scalar_function(
        "baton_search_contains",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |context| {
            let haystack = match context.get_raw(0) {
                ValueRef::Text(bytes) => std::str::from_utf8(bytes).unwrap_or(""),
                _ => "",
            };
            let query = match context.get_raw(1) {
                ValueRef::Text(bytes) => std::str::from_utf8(bytes).unwrap_or(""),
                _ => "",
            };
            Ok(i64::from(
                !query.is_empty() && crate::search::contains_folded(haystack, query),
            ))
        },
    )?;
    Ok(())
}

impl BatonStore {
    pub fn open(path: &Path) -> Result<BatonStore> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let fresh = !path.exists()
            || std::fs::metadata(path)
                .map(|metadata| metadata.len() == 0)
                .unwrap_or(false);
        let db = Connection::open(path)?;
        // Several baton processes can share the same store (for example two
        // project windows). Wait for another writer instead of failing the
        // command immediately with SQLITE_BUSY.
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        if fresh {
            db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        }
        db.pragma_update(None, "journal_mode", "WAL")?;
        apply_schema(&db)?;
        register_search_functions(&db)?;
        Ok(BatonStore {
            db,
            home: store_home(path),
            db_path: Some(path.to_path_buf()),
            host_id: None,
        })
    }

    /// Opens the writable store as a host generation. Every write must match a
    /// live claim carrying this id. Claiming itself uses the untracked row path.
    pub fn open_hosted(path: &Path, host_id: &str) -> Result<BatonStore> {
        let mut store = Self::open(path)?;
        store.host_id = Some(host_id.to_string());
        Ok(store)
    }

    pub fn host_id(&self) -> Option<&str> {
        self.host_id.as_deref()
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Open a store for a CLI client. A trusted host child keeps its generation.
    /// Every other client checks the live claim without running schema DDL, and
    /// refuses with exit 4 while a host owns the store. The check and the
    /// subsequent writable open share the write lock, so claim acquisition
    /// cannot slip between them.
    pub fn open_client(path: &Path, host_id: Option<&str>) -> Result<BatonStore> {
        if let Some(host_id) = host_id {
            return Self::open_hosted(path, host_id);
        }
        let lock = if let Some(home) = store_home(path) {
            match crate::claim::acquire_write_lock(&home, crate::claim::LOCK_WAIT)? {
                crate::claim::LockAttempt::Acquired(lock) => Some(lock),
                crate::claim::LockAttempt::Busy => {
                    anyhow::bail!("write_lock_busy: another Baton process is writing")
                }
                crate::claim::LockAttempt::Unsupported => None,
            }
        } else {
            None
        };
        let result = (|| {
            if !path.exists() {
                return Self::open(path);
            }
            let db = Connection::open(path)?;
            db.busy_timeout(std::time::Duration::from_secs(5))?;
            let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            if version > SCHEMA_VERSION {
                return Err(schema_too_new(version));
            }
            // Read the claim before any DDL, so a new binary never migrates a
            // store an older host still owns. A schema before host_claim cannot
            // be host-owned.
            let claim = if version >= HOST_CLAIM_SCHEMA_VERSION {
                Self::get_host_claim_from(&db)?
            } else {
                None
            };
            if let Some(claim) = claim.filter(|claim| {
                crate::process::process_identity_alive(claim.pid, Some(&claim.process_start))
            }) {
                return Err(ClientRefusal {
                    owner_pid: claim.pid,
                    owner_start: claim.process_start,
                }
                .into());
            }
            db.pragma_update(None, "journal_mode", "WAL")?;
            apply_schema(&db)?;
            register_search_functions(&db)?;
            Ok(BatonStore {
                db,
                home: store_home(path),
                db_path: Some(path.to_path_buf()),
                host_id: None,
            })
        })();
        drop(lock);
        result
    }

    /// Open an existing store without running schema migration or taking a
    /// writer path. This is the read-only client entry point for a host-owned
    /// store. A pre-versioned or future schema is refused rather than guessed.
    pub fn open_read_only(path: &Path) -> Result<BatonStore> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version < SCHEMA_VERSION {
            anyhow::bail!(
                "schema_too_old: store schema {version}, binary expects {SCHEMA_VERSION}"
            );
        }
        if version > SCHEMA_VERSION {
            return Err(schema_too_new(version));
        }
        db.pragma_update(None, "query_only", true)?;
        register_search_functions(&db)?;
        Ok(BatonStore {
            db,
            home: store_home(path),
            db_path: Some(path.to_path_buf()),
            host_id: None,
        })
    }

    /// Opens a short-lived writable connection for the live host generation
    /// without re-running the migration DDL the host already sealed. Onboarding
    /// writes (project registration, folder-pick audits) use this so a slow
    /// ordered worker command cannot hold up the setup surface.
    pub fn open_host_connection(path: &Path, host_id: Option<&str>) -> Result<BatonStore> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version < SCHEMA_VERSION {
            anyhow::bail!(
                "schema_too_old: store schema {version}, binary expects {SCHEMA_VERSION}"
            );
        }
        if version > SCHEMA_VERSION {
            return Err(schema_too_new(version));
        }
        register_search_functions(&db)?;
        Ok(BatonStore {
            db,
            home: store_home(path),
            db_path: Some(path.to_path_buf()),
            host_id: host_id.map(str::to_string),
        })
    }

    /// Reads the host claim without enforcing the current schema, so a client
    /// whose binary is newer than the running host can still see which process
    /// owns the store and stop it before taking over. A store that predates
    /// the `host_claim` table has no claim.
    pub fn read_host_claim_any_schema(path: &Path) -> Result<Option<HostClaimRow>> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version < HOST_CLAIM_SCHEMA_VERSION {
            return Ok(None);
        }
        let has_claim_table: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'host_claim')",
            [],
            |row| row.get(0),
        )?;
        if !has_claim_table {
            return Ok(None);
        }
        Self::get_host_claim_from(&db)
    }

    pub fn memory() -> Result<BatonStore> {
        let db = Connection::open_in_memory()?;
        apply_schema(&db)?;
        register_search_functions(&db)?;
        Ok(BatonStore {
            db,
            home: None,
            db_path: None,
            host_id: None,
        })
    }

    fn incremental_vacuum(&self) -> Result<()> {
        let mode: i64 = self
            .db
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
        if mode == 2 {
            let mut statement = self.db.prepare("PRAGMA incremental_vacuum")?;
            let mut rows = statement.query([])?;
            while rows.next()?.is_some() {}
        }
        Ok(())
    }

    fn write(&self) -> Result<WriteGuard<'_>> {
        let lock = if let Some(home) = self.home.as_deref() {
            match crate::claim::acquire_write_lock(home, crate::claim::LOCK_WAIT)? {
                crate::claim::LockAttempt::Acquired(lock) => Some(lock),
                crate::claim::LockAttempt::Busy => {
                    anyhow::bail!("write_lock_busy: another Baton process is writing")
                }
                crate::claim::LockAttempt::Unsupported => None,
            }
        } else {
            None
        };
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        self.ensure_write_fence(&tx)?;
        Ok(WriteGuard { tx, _lock: lock })
    }

    fn write_execute(&self, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
        let write = self.write()?;
        let changed = write.execute(sql, params)?;
        write.commit()?;
        Ok(changed)
    }

    fn ensure_write_fence(&self, db: &Connection) -> Result<()> {
        let claim = Self::get_host_claim_from(db)?;
        let live = claim.and_then(|claim| {
            crate::process::process_identity_alive(claim.pid, Some(&claim.process_start))
                .then_some(claim)
        });
        match (self.host_id.as_deref(), live.as_ref()) {
            (Some(expected), Some(claim)) if claim.host_id == expected => Ok(()),
            (Some(_), claim) => Err(NotTheHost {
                owner_pid: claim.map(|claim| claim.pid),
                host_id: claim.map(|claim| claim.host_id.clone()),
            }
            .into()),
            (None, Some(claim)) => Err(NotTheHost {
                owner_pid: Some(claim.pid),
                host_id: Some(claim.host_id.clone()),
            }
            .into()),
            (None, None) => Ok(()),
        }
    }

    pub fn create_thread(&self, input: NewThread) -> Result<ThreadRow> {
        self.create_thread_with_id(input, Uuid::new_v4().to_string())
    }

    pub fn create_thread_with_mode(
        &self,
        input: NewThread,
        session_mode: SessionMode,
    ) -> Result<ThreadRow> {
        self.create_thread_with_id_and_mode(input, Uuid::new_v4().to_string(), session_mode)
    }

    pub fn create_thread_with_id(&self, input: NewThread, id: String) -> Result<ThreadRow> {
        self.create_thread_with_id_and_mode(input, id, SessionMode::Single)
    }

    pub fn create_thread_with_id_and_mode(
        &self,
        input: NewThread,
        id: String,
        session_mode: SessionMode,
    ) -> Result<ThreadRow> {
        let now = now_iso();
        let provider_key = input
            .provider_key
            .clone()
            .unwrap_or_else(|| input.current_provider.into());
        let project_root = crate::worktree::project_identity_root(Path::new(&input.cwd))
            .map(|path| path.to_string_lossy().to_string())
            .or_else(|| Path::new(&input.cwd).is_dir().then(|| input.cwd.clone()));
        self.write_execute(
            "INSERT INTO threads (id, title, cwd, current_provider, current_model, model_explicit, permission_mode, goal, goal_paused, session_mode, created_at, updated_at, project_root) VALUES (?, ?, ?, ?, ?, ?, 'default', NULL, 0, ?, ?, ?, ?)",
            params![id, input.title, input.cwd, provider_key.as_str(), input.current_model, input.current_model.is_some() as i64, session_mode.as_str(), now, now, project_root],
        )?;
        Ok(ThreadRow {
            id,
            title: input.title,
            cwd: input.cwd,
            provider_key,
            current_provider: input.current_provider,
            model_explicit: input.current_model.is_some(),
            current_model: input.current_model,
            reasoning_effort: None,
            permission_mode: PermissionMode::Default,
            goal: None,
            goal_paused: false,
            goal_status: GoalStatus::Active,
            goal_started_at: None,
            goal_paused_at: None,
            goal_checks: 0,
            goal_last_check: None,
            session_mode,
            pinned: false,
            pin_order_key: None,
            snoozed_at: None,
            snoozed_until: None,
            archived_at: None,
            project_root,
            role: None,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    /// Branches a thread's conversation into a new thread without copying
    /// native provider sessions. The first turn in the fork therefore gets a
    /// transcript handoff rather than sharing a live provider session.
    pub fn fork_thread(&self, source_id: &str, title: &str) -> Result<ThreadRow> {
        let (thread, _, _) =
            self.fork_thread_inner(source_id, title, ForkBoundary::Whole, ForkAudit::None)?;
        Ok(thread)
    }

    /// The latest turn that carries an assistant reply. A tail of failed or
    /// interrupted turns with no reply is left out. An open turn blocks the
    /// fork. Imported threads carry messages without turn rows, so their
    /// replies count here.
    pub fn latest_fork_turn(&self, source_id: &str) -> Result<i64> {
        self.get_thread(source_id)?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {source_id}"))?;
        let turns = self.list_turn_records(source_id)?;
        let messages = self.list_messages(source_id)?;
        Self::latest_reply_turn(&turns, &messages)
    }

    /// The latest replied cutoff plus the identity a native fork commit has to
    /// match. Resolve this before the provider call and pass it back to
    /// `fork_native_thread_at_cutoff`.
    pub fn latest_fork_cutoff(&self, source_id: &str) -> Result<ForkCutoff> {
        let source = self
            .get_thread(source_id)?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {source_id}"))?;
        let turns = self.list_turn_records(source_id)?;
        let messages = self.list_messages(source_id)?;
        let turn = Self::latest_reply_turn(&turns, &messages)?;
        let session = self.get_provider_session(source_id, source.current_provider)?;
        let identity = Self::fork_identity(
            &messages,
            turn,
            session
                .as_ref()
                .map(|session| session.native_session_id.as_str()),
        )?;
        Ok(ForkCutoff { turn, identity })
    }

    /// Branch through the latest assistant reply and return the cutoff so the
    /// caller can name what the fork kept. The cutoff, copy, and commit share
    /// one write transaction.
    pub fn fork_thread_from_last_reply(
        &self,
        source_id: &str,
        title: &str,
    ) -> Result<(ThreadRow, i64)> {
        let (thread, _, cutoff) =
            self.fork_thread_inner(source_id, title, ForkBoundary::LatestReply, ForkAudit::None)?;
        let cutoff = cutoff.ok_or_else(|| anyhow::anyhow!("fork cutoff was not resolved"))?;
        Ok((thread, cutoff))
    }

    /// A latest-reply fork and its audit event commit together.
    pub fn fork_thread_from_last_reply_with_audit(
        &self,
        source_id: &str,
        title: &str,
        event: &NewAuditEvent,
    ) -> Result<(ThreadRow, i64, AuditEventRow)> {
        let (thread, audit, cutoff) = self.fork_thread_inner(
            source_id,
            title,
            ForkBoundary::LatestReply,
            ForkAudit::Fixed(event),
        )?;
        let audit = audit.ok_or_else(|| anyhow::anyhow!("fork audit event was not written"))?;
        let cutoff = cutoff.ok_or_else(|| anyhow::anyhow!("fork cutoff was not resolved"))?;
        Ok((thread, cutoff, audit))
    }

    /// Build the audit event after the latest-reply cutoff is resolved, so its
    /// digest names the cutoff the transaction actually kept.
    pub fn fork_thread_from_last_reply_with_audit_builder<F>(
        &self,
        source_id: &str,
        title: &str,
        build: F,
    ) -> Result<(ThreadRow, i64, AuditEventRow)>
    where
        F: Fn(i64) -> Result<NewAuditEvent>,
    {
        let (thread, audit, cutoff) = self.fork_thread_inner(
            source_id,
            title,
            ForkBoundary::LatestReply,
            ForkAudit::LatestReply(&build),
        )?;
        let audit = audit.ok_or_else(|| anyhow::anyhow!("fork audit event was not written"))?;
        let cutoff = cutoff.ok_or_else(|| anyhow::anyhow!("fork cutoff was not resolved"))?;
        Ok((thread, cutoff, audit))
    }

    /// Create the transcript for a native fork. An explicit turn keeps the
    /// caller's cutoff, while a default fork verifies the cutoff the provider
    /// call used. A whole-session provider also verifies that no later message
    /// exists. The recheck and copy share one write transaction.
    pub fn fork_native_thread_at_cutoff(
        &self,
        source_id: &str,
        title: &str,
        cutoff: NativeForkCutoff<'_>,
        whole_session: bool,
    ) -> Result<ThreadRow> {
        let boundary = Self::native_fork_boundary(cutoff, whole_session);
        let (thread, _, _) = self.fork_thread_inner(source_id, title, boundary, ForkAudit::None)?;
        Ok(thread)
    }

    /// The audited form of a native fork's transcript copy.
    pub fn fork_native_thread_at_cutoff_with_audit(
        &self,
        source_id: &str,
        title: &str,
        cutoff: NativeForkCutoff<'_>,
        whole_session: bool,
        event: &NewAuditEvent,
    ) -> Result<(ThreadRow, AuditEventRow)> {
        let boundary = Self::native_fork_boundary(cutoff, whole_session);
        let (thread, audit, _) =
            self.fork_thread_inner(source_id, title, boundary, ForkAudit::Fixed(event))?;
        let audit = audit.ok_or_else(|| anyhow::anyhow!("fork audit event was not written"))?;
        Ok((thread, audit))
    }

    fn native_fork_boundary(cutoff: NativeForkCutoff<'_>, whole_session: bool) -> ForkBoundary {
        match cutoff {
            NativeForkCutoff::Turn(turn) => ForkBoundary::Turn(turn),
            NativeForkCutoff::Resolved(cutoff) => {
                let identity = cutoff.identity.clone();
                if whole_session {
                    ForkBoundary::VerifiedWholeSessionCutoff {
                        cutoff: cutoff.turn,
                        identity,
                    }
                } else {
                    ForkBoundary::VerifiedLatestReply {
                        cutoff: cutoff.turn,
                        identity,
                    }
                }
            }
        }
    }

    /// A native cutoff must belong to the active provider. An imported thread
    /// with no turn row has no recorded provider at the cutoff and is left to
    /// the provider-specific fork path.
    pub fn ensure_fork_turn_provider(
        &self,
        source_id: &str,
        cutoff: i64,
        provider: ProviderId,
    ) -> Result<()> {
        let turns = self.list_turn_records(source_id)?;
        if let Some(turn) = turns.iter().find(|turn| turn.turn == cutoff) {
            if turn.provider != provider {
                anyhow::bail!(
                    "turn {cutoff} ran on {}, but the active provider is {provider}; omit --native to fork the transcript",
                    turn.provider
                );
            }
        }
        Ok(())
    }

    /// Validates a fork cutoff and returns the provider turn id to use for a
    /// native fork. Without an explicit cutoff it follows the latest assistant
    /// reply. The caller can run the provider fork before creating the thread.
    pub fn fork_provider_turn_id(
        &self,
        source_id: &str,
        through_turn: Option<i64>,
    ) -> Result<Option<String>> {
        let source = self
            .get_thread(source_id)?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {source_id}"))?;
        let turns = self.list_turn_records(source_id)?;
        let provider_turn = |turn: &TurnRow| -> Result<Option<String>> {
            if turn.provider != source.current_provider {
                anyhow::bail!(
                    "turn {} ran on {}, but the active provider is {}; choose a turn from {} or omit --native",
                    turn.turn,
                    turn.provider,
                    source.current_provider,
                    source.current_provider
                );
            }
            Ok(turn.provider_turn_id.clone())
        };
        match through_turn {
            Some(cutoff) => match turns.iter().find(|turn| turn.turn == cutoff) {
                Some(turn) => {
                    if !turn.phase.is_terminal() {
                        anyhow::bail!("turn {cutoff} is not terminal");
                    }
                    provider_turn(turn)
                }
                None => {
                    let messages = self.list_messages(source_id)?;
                    Self::check_fork_turn(&turns, &messages, cutoff)?;
                    Ok(None)
                }
            },
            None => {
                let messages = self.list_messages(source_id)?;
                let cutoff = Self::latest_reply_turn(&turns, &messages)?;
                match turns.iter().find(|turn| turn.turn == cutoff) {
                    Some(turn) => provider_turn(turn),
                    None => Ok(None),
                }
            }
        }
    }

    /// Branches a thread through a specific terminal turn. Later turns,
    /// including a currently open turn, are left in the source thread.
    pub fn fork_thread_through_turn(
        &self,
        source_id: &str,
        title: &str,
        through_turn: Option<i64>,
    ) -> Result<ThreadRow> {
        let boundary = match through_turn {
            Some(turn) => ForkBoundary::Turn(turn),
            None => ForkBoundary::Whole,
        };
        let (thread, _, _) = self.fork_thread_inner(source_id, title, boundary, ForkAudit::None)?;
        Ok(thread)
    }

    /// A fork and its audit event commit together. The event's thread id is
    /// replaced with the new thread id; the caller supplies a digest over the
    /// source, title, and cutoff.
    pub fn fork_thread_through_turn_with_audit(
        &self,
        source_id: &str,
        title: &str,
        through_turn: Option<i64>,
        event: &NewAuditEvent,
    ) -> Result<(ThreadRow, AuditEventRow)> {
        let boundary = match through_turn {
            Some(turn) => ForkBoundary::Turn(turn),
            None => ForkBoundary::Whole,
        };
        let (thread, audit, _) =
            self.fork_thread_inner(source_id, title, boundary, ForkAudit::Fixed(event))?;
        let audit = audit.ok_or_else(|| anyhow::anyhow!("fork audit event was not written"))?;
        Ok((thread, audit))
    }

    fn latest_reply_turn(turns: &[TurnRow], messages: &[MessageRow]) -> Result<i64> {
        if turns.iter().any(|turn| !turn.phase.is_terminal()) {
            anyhow::bail!("cannot fork while a turn is open");
        }
        messages
            .iter()
            .filter(|message| message.turn > 0 && message.role == "assistant")
            .map(|message| message.turn)
            .max()
            .ok_or_else(|| anyhow::anyhow!("no completed assistant reply to fork from"))
    }

    /// Terminal output and orchestration notes carry turn 0 with increasing
    /// ids. Bound them by the last stored message at or before the cutoff so a
    /// fork never shows output recorded after the turn it reports as its end.
    fn bound_messages_to_cutoff(messages: &mut Vec<MessageRow>, cutoff: i64) {
        let boundary = messages
            .iter()
            .filter(|message| message.turn > 0 && message.turn <= cutoff)
            .map(|message| message.id)
            .max()
            .or_else(|| {
                messages
                    .iter()
                    .filter(|message| message.turn > cutoff)
                    .map(|message| message.id)
                    .min()
                    .and_then(|id| id.checked_sub(1))
            });
        messages.retain(|message| {
            if message.turn > 0 {
                message.turn <= cutoff
            } else {
                boundary.is_none_or(|boundary| message.id <= boundary)
            }
        });
    }

    /// A digest over the messages the provider copied and the provider session
    /// they came from. Message ids are AUTOINCREMENT, so a rewind that deletes
    /// and re-adds a turn produces a different digest even when the number and
    /// text repeat.
    fn fork_identity(
        messages: &[MessageRow],
        cutoff: i64,
        session: Option<&str>,
    ) -> Result<String> {
        let history = messages
            .iter()
            .filter(|message| message.turn > 0 && message.turn <= cutoff)
            .map(|message| serde_json::json!([message.id, message.turn, message.role]))
            .collect::<Vec<_>>();
        crate::audit::payload_digest(&serde_json::json!({
            "native_session_id": session,
            "messages": history,
        }))
    }

    fn verify_fork_identity(
        &self,
        source: &ThreadRow,
        messages: &[MessageRow],
        cutoff: i64,
        expected: &str,
    ) -> Result<()> {
        let session = self.get_provider_session(&source.id, source.current_provider)?;
        let current = Self::fork_identity(
            messages,
            cutoff,
            session
                .as_ref()
                .map(|session| session.native_session_id.as_str()),
        )?;
        if current != expected {
            anyhow::bail!(
                "source history changed after the native fork: the messages at or before turn {cutoff} were replaced"
            );
        }
        Ok(())
    }

    fn check_fork_turn(turns: &[TurnRow], messages: &[MessageRow], cutoff: i64) -> Result<()> {
        if cutoff <= 0 {
            anyhow::bail!("turn {cutoff} not found in thread");
        }
        match turns.iter().find(|turn| turn.turn == cutoff) {
            Some(turn) if !turn.phase.is_terminal() => {
                anyhow::bail!("turn {cutoff} is not terminal")
            }
            Some(_) => Ok(()),
            None if messages
                .iter()
                .any(|message| message.turn == cutoff && message.role == "assistant") =>
            {
                Ok(())
            }
            None => anyhow::bail!("turn {cutoff} not found in thread"),
        }
    }

    fn fork_thread_inner(
        &self,
        source_id: &str,
        title: &str,
        boundary: ForkBoundary,
        audit: ForkAudit<'_>,
    ) -> Result<(ThreadRow, Option<AuditEventRow>, Option<i64>)> {
        let tx = self.write()?;
        let source = tx
            .query_row(
                &format!("SELECT {THREAD_COLUMNS} FROM threads WHERE id = ?"),
                params![source_id],
                map_thread,
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("thread not found: {source_id}"))?;
        let mut messages = {
            let mut statement = tx.prepare(
                "SELECT id, thread_id, turn, role, provider, model, text, created_at FROM messages WHERE thread_id = ? ORDER BY id",
            )?;
            let rows = statement
                .query_map(params![source_id], Self::map_message)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let mut turns = {
            let mut statement = tx.prepare(
                "SELECT thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start, owner_grant_id, profile FROM turns WHERE thread_id = ? ORDER BY turn",
            )?;
            let rows = statement
                .query_map(params![source_id], Self::map_turn)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let cutoff = match boundary {
            ForkBoundary::Whole => {
                if turns.iter().any(|turn| !turn.phase.is_terminal()) {
                    anyhow::bail!("cannot fork while a turn is open");
                }
                None
            }
            ForkBoundary::Turn(cutoff) => {
                Self::check_fork_turn(&turns, &messages, cutoff)?;
                Self::bound_messages_to_cutoff(&mut messages, cutoff);
                turns.retain(|turn| turn.turn <= cutoff);
                Some(cutoff)
            }
            ForkBoundary::LatestReply => {
                let cutoff = Self::latest_reply_turn(&turns, &messages)?;
                Self::bound_messages_to_cutoff(&mut messages, cutoff);
                turns.retain(|turn| turn.turn <= cutoff);
                Some(cutoff)
            }
            ForkBoundary::VerifiedLatestReply { cutoff, identity } => {
                let latest = Self::latest_reply_turn(&turns, &messages)?;
                if latest != cutoff {
                    anyhow::bail!(
                        "source changed after the native fork: latest reply turn is {latest}, fork used turn {cutoff}"
                    );
                }
                self.verify_fork_identity(&source, &messages, cutoff, &identity)?;
                Self::bound_messages_to_cutoff(&mut messages, cutoff);
                turns.retain(|turn| turn.turn <= cutoff);
                Some(cutoff)
            }
            ForkBoundary::VerifiedWholeSessionCutoff { cutoff, identity } => {
                let latest = Self::latest_reply_turn(&turns, &messages)?;
                let last = messages
                    .iter()
                    .map(|message| message.turn)
                    .max()
                    .unwrap_or(0);
                if latest != cutoff || last > cutoff {
                    anyhow::bail!(
                        "source changed after the native fork: latest reply turn is {latest}, latest message turn is {last}, fork used turn {cutoff}"
                    );
                }
                self.verify_fork_identity(&source, &messages, cutoff, &identity)?;
                Self::bound_messages_to_cutoff(&mut messages, cutoff);
                turns.retain(|turn| turn.turn <= cutoff);
                Some(cutoff)
            }
        };
        let id = Uuid::new_v4().to_string();
        let now = now_iso();
        tx.execute(
            "INSERT INTO threads (id, title, cwd, current_provider, current_model, model_explicit, reasoning_effort, permission_mode, goal, goal_paused, goal_status, goal_started_at, goal_paused_at, goal_checks, goal_last_check, session_mode, role, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                title,
                source.cwd,
                source.provider_key.as_str(),
                source.current_model,
                source.model_explicit as i64,
                source.reasoning_effort,
                source.permission_mode.as_str(),
                source.goal,
                source.goal_paused as i64,
                source.goal_status.as_str(),
                source.goal_started_at,
                source.goal_paused_at,
                source.goal_checks,
                source.goal_last_check,
                source.session_mode.as_str(),
                source.role,
                now,
                now,
            ],
        )?;
        tx.execute(
            "INSERT INTO thread_profiles (thread_id, provider, profile, updated_at) SELECT ?, provider, profile, ? FROM thread_profiles WHERE thread_id = ?",
            params![&id, &now, source_id],
        )?;
        for message in messages {
            tx.execute(
                "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    message.turn,
                    message.role,
                    message.provider,
                    message.model,
                    message.text,
                    message.created_at,
                ],
            )?;
        }
        for turn in turns {
            tx.execute(
                "INSERT INTO turns (thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    turn.turn,
                    turn.provider.as_str(),
                    turn.model,
                    turn.phase.as_str(),
                    turn.error,
                    turn.provider_turn_id,
                    turn.started_at,
                    turn.ended_at,
                ],
            )?;
        }
        let event = match audit {
            ForkAudit::None => None,
            ForkAudit::Fixed(event) => Some(event.clone()),
            ForkAudit::LatestReply(build) => {
                let cutoff =
                    cutoff.ok_or_else(|| anyhow::anyhow!("fork cutoff was not resolved"))?;
                Some(build(cutoff)?)
            }
        };
        let audit = if let Some(mut event) = event {
            event.thread_id = Some(id.clone());
            let created_at = now_iso();
            let audit_id = Self::insert_audit_event_in(&tx, &event, &created_at)?;
            Some(Self::audit_event_row(audit_id, created_at, &event))
        } else {
            None
        };
        tx.commit()?;
        let thread = self
            .get_thread(&id)?
            .ok_or_else(|| anyhow::anyhow!("forked thread disappeared: {id}"))?;
        Ok((thread, audit, cutoff))
    }

    /// Marks a forked thread as a side chat without changing the source. A
    /// side chat is a bounded question, so an inherited persistent effort is
    /// cleared and the harness resolves the model default. The marker and the
    /// clear commit together.
    pub fn mark_side_chat(&self, thread_id: &str, source_thread_id: &str) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "INSERT OR REPLACE INTO side_chats (thread_id, source_thread_id, created_at) VALUES (?, ?, ?)",
            params![thread_id, source_thread_id, now_iso()],
        )?;
        tx.execute(
            "UPDATE threads SET reasoning_effort = NULL WHERE id = ? AND reasoning_effort = 'persistent'",
            params![thread_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A fork marked as a side chat, read after the marker applies so the
    /// returned row already reflects the cleared persistent effort.
    pub fn fork_side_chat(
        &self,
        source_id: &str,
        title: &str,
        through_turn: Option<i64>,
    ) -> Result<ThreadRow> {
        let thread = self.fork_thread_through_turn(source_id, title, through_turn)?;
        self.mark_side_chat(&thread.id, source_id)?;
        self.get_thread(&thread.id)?
            .ok_or_else(|| anyhow::anyhow!("side chat disappeared: {}", thread.id))
    }

    /// The thread a side chat was forked from, if this thread is one.
    pub fn side_chat_source(&self, thread_id: &str) -> Result<Option<ThreadRow>> {
        let source: Option<String> = self
            .db
            .query_row(
                "SELECT source_thread_id FROM side_chats WHERE thread_id = ?1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()?;
        match source {
            Some(source) => self.get_thread(&source),
            None => Ok(None),
        }
    }

    /// When the side chat was forked. Messages created after this time are the
    /// fork delta that `/merge-back` transfers to the source.
    pub fn side_chat_forked_at(&self, thread_id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT created_at FROM side_chats WHERE thread_id = ?1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn add_schedule(
        &self,
        thread_id: &str,
        prompt: &str,
        expression: &str,
        next_run_at: &str,
    ) -> Result<ScheduleRow> {
        let now = now_iso();
        let row = ScheduleRow {
            id: Uuid::new_v4().to_string(),
            thread_id: thread_id.to_string(),
            prompt: prompt.to_string(),
            expression: expression.to_string(),
            next_run_at: next_run_at.to_string(),
            last_run_at: None,
            created_at: now.clone(),
            enabled: true,
            claimed_at: None,
        };
        self.write_execute(
            "INSERT INTO schedules (id, thread_id, prompt, expression, next_run_at, created_at, enabled) VALUES (?, ?, ?, ?, ?, ?, 1)",
            params![
                row.id,
                row.thread_id,
                row.prompt,
                row.expression,
                row.next_run_at,
                row.created_at
            ],
        )?;
        Ok(row)
    }

    pub fn save_pending_resume(&self, row: &PendingResumeRow) -> Result<()> {
        self.write_execute(
            "INSERT OR REPLACE INTO pending_resumes
                (thread_id, turn, provider, prompt, due_at, reset_stamp, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                row.thread_id,
                row.turn,
                row.provider.as_str(),
                row.prompt,
                row.due_at,
                row.reset_stamp,
                row.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn remove_pending_resume(&self, thread_id: &str) -> Result<bool> {
        let changed = self.write_execute(
            "DELETE FROM pending_resumes WHERE thread_id = ?",
            params![thread_id],
        )?;
        Ok(changed > 0)
    }

    pub fn list_pending_resumes(&self) -> Result<Vec<PendingResumeRow>> {
        let mut statement = self.db.prepare(
            "SELECT thread_id, turn, provider, prompt, due_at, reset_stamp, created_at
             FROM pending_resumes ORDER BY due_at, thread_id",
        )?;
        let rows = statement
            .query_map([], pending_resume_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn due_pending_resumes(&self, now: i64) -> Result<Vec<PendingResumeRow>> {
        let mut statement = self.db.prepare(
            "SELECT thread_id, turn, provider, prompt, due_at, reset_stamp, created_at
             FROM pending_resumes WHERE due_at <= ? ORDER BY due_at, thread_id",
        )?;
        let rows = statement
            .query_map(params![now], pending_resume_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn list_schedules(&self) -> Result<Vec<ScheduleRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, prompt, expression, next_run_at, last_run_at, created_at, enabled, claimed_at FROM schedules ORDER BY next_run_at, id",
        )?;
        let rows = statement
            .query_map([], schedule_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Records one automation run: a fired cron tick, a skipped missed tick,
    /// or a manual Run now. Rows are listed newest first.
    pub fn add_schedule_run(
        &self,
        schedule_id: &str,
        thread_id: &str,
        trigger: &str,
        status: &str,
        fired_for: Option<&str>,
        error: Option<&str>,
    ) -> Result<ScheduleRunRow> {
        let tx = self.write()?;
        let row = ScheduleRunRow {
            id: uuid::Uuid::new_v4().to_string(),
            schedule_id: schedule_id.to_string(),
            thread_id: thread_id.to_string(),
            trigger: trigger.to_string(),
            status: status.to_string(),
            fired_for: fired_for.map(str::to_string),
            error: error.map(str::to_string),
            created_at: now_iso(),
        };
        tx.execute(
            "INSERT INTO schedule_runs (id, schedule_id, thread_id, trigger, status, fired_for, error, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                row.id,
                row.schedule_id,
                row.thread_id,
                row.trigger,
                row.status,
                row.fired_for,
                row.error,
                row.created_at
            ],
        )?;
        tx.commit()?;
        Ok(row)
    }

    pub fn list_schedule_runs(
        &self,
        schedule_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ScheduleRunRow>> {
        let limit = limit.clamp(1, 50) as i64;
        if let Some(schedule_id) = schedule_id {
            let mut statement = self.db.prepare(
                "SELECT id, schedule_id, thread_id, trigger, status, fired_for, error, created_at FROM schedule_runs WHERE schedule_id = ? ORDER BY created_at DESC, id DESC LIMIT ?",
            )?;
            let rows = statement
                .query_map(params![schedule_id, limit], schedule_run_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            return Ok(rows);
        }
        let mut statement = self.db.prepare(
            "SELECT id, schedule_id, thread_id, trigger, status, fired_for, error, created_at FROM schedule_runs ORDER BY created_at DESC, id DESC LIMIT ?",
        )?;
        let rows = statement
            .query_map(params![limit], schedule_run_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn due_schedules_at(&self, now: &str) -> Result<Vec<ScheduleRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, prompt, expression, next_run_at, last_run_at, created_at, enabled, claimed_at FROM schedules WHERE enabled = 1 AND next_run_at <= ? ORDER BY next_run_at, id",
        )?;
        let rows = statement
            .query_map(params![now], schedule_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Claims one due tick with an optimistic compare-and-set. A second host
    /// or scheduler that still holds the old `next_run_at` loses the race.
    pub fn claim_schedule(
        &self,
        id: &str,
        expected_next_run_at: &str,
        next_run_at: &str,
        claimed_at: &str,
    ) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET last_run_at = next_run_at, next_run_at = ?, claimed_at = ? WHERE id = ? AND next_run_at = ? AND enabled = 1",
            params![next_run_at, claimed_at, id, expected_next_run_at],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Marks a claimed tick as accepted once its turn is submitted, so a
    /// restart does not reclaim a tick that already reached the engine.
    pub fn accept_schedule_claim(&self, id: &str, claimed_next_run_at: &str) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET claimed_at = NULL WHERE id = ? AND next_run_at = ? AND enabled = 1",
            params![id, claimed_next_run_at],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Reclaims every lease left by a stopped process. The host claim makes a
    /// live host the only writer, so a lease at startup belongs to a process
    /// that is gone. The row becomes due again with no recorded run.
    pub fn reclaim_orphaned_schedule_claims(&self) -> Result<usize> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET next_run_at = last_run_at, last_run_at = NULL, claimed_at = NULL WHERE claimed_at IS NOT NULL AND last_run_at IS NOT NULL AND enabled = 1",
            [],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// Releases a claim that did not start a turn, restoring both timestamps
    /// so the next scan retries the same occurrence. A stale claimed value
    /// loses, so a second scheduler cannot undo a later claim.
    pub fn release_schedule_claim(
        &self,
        id: &str,
        previous_last_run_at: Option<&str>,
        due_next_run_at: &str,
        claimed_next_run_at: &str,
    ) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET last_run_at = ?1, next_run_at = ?2, claimed_at = NULL WHERE id = ?3 AND next_run_at = ?4 AND enabled = 1",
            params![previous_last_run_at, due_next_run_at, id, claimed_next_run_at],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Pauses one schedule. Returns false when it was already paused, so a
    /// repeated command can say so instead of writing an audit row.
    pub fn pause_schedule(&self, id: &str) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET enabled = 0, claimed_at = NULL WHERE id = ?1 AND enabled = 1",
            params![id],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Pauses one schedule and records why in the same transaction, so an
    /// orphaned schedule stops retrying without an unexplained pause.
    pub fn pause_schedule_with_audit(&self, id: &str, event: &NewAuditEvent) -> Result<bool> {
        let created_at = now_iso();
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET enabled = 0, claimed_at = NULL WHERE id = ?1 AND enabled = 1",
            params![id],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(true)
    }

    /// Resumes one schedule and moves its next run to a caller-computed time, so
    /// a long pause does not replay a missed tick on the next host scan.
    pub fn resume_schedule(&self, id: &str, next_run_at: &str) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET enabled = 1, next_run_at = ?1, claimed_at = NULL WHERE id = ?2 AND enabled = 0",
            params![next_run_at, id],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Resumes one schedule and records the grant audit row in the same
    /// transaction, so a socket client cannot leave an unexplained resume.
    pub fn resume_schedule_with_audit(
        &self,
        id: &str,
        next_run_at: &str,
        event: &NewAuditEvent,
    ) -> Result<bool> {
        let created_at = now_iso();
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET enabled = 1, next_run_at = ?1, claimed_at = NULL WHERE id = ?2 AND enabled = 0",
            params![next_run_at, id],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(true)
    }

    /// Moves a due row forward without recording a run. The invalid-expression
    /// path uses this: the tick was consumed so the row cannot spin, but no
    /// turn ran and `last_run_at` must stay empty.
    pub fn defer_schedule(
        &self,
        id: &str,
        expected_next_run_at: &str,
        next_run_at: &str,
    ) -> Result<bool> {
        self.advance_schedule_without_run(id, expected_next_run_at, next_run_at)
    }

    /// Consumes a missed tick under the skip policy. No turn ran, so
    /// `last_run_at` stays at the previous real run.
    pub fn skip_schedule(
        &self,
        id: &str,
        expected_next_run_at: &str,
        next_run_at: &str,
    ) -> Result<bool> {
        self.advance_schedule_without_run(id, expected_next_run_at, next_run_at)
    }

    /// Consumes a missed tick and records its audit row in one transaction. A
    /// lost compare-and-set writes no row, and a failed insert rolls the
    /// advance back, so a consumed skip always has its `schedule.skip` event.
    pub fn skip_schedule_with_audit(
        &self,
        id: &str,
        expected_next_run_at: &str,
        next_run_at: &str,
        event: &NewAuditEvent,
    ) -> Result<bool> {
        let created_at = now_iso();
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET next_run_at = ?1, claimed_at = NULL WHERE id = ?2 AND next_run_at = ?3 AND enabled = 1",
            params![next_run_at, id, expected_next_run_at],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(true)
    }

    fn advance_schedule_without_run(
        &self,
        id: &str,
        expected_next_run_at: &str,
        next_run_at: &str,
    ) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE schedules SET next_run_at = ?1, claimed_at = NULL WHERE id = ?2 AND next_run_at = ?3 AND enabled = 1",
            params![next_run_at, id, expected_next_run_at],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Stores the model-reported context window and the latest request's
    /// tokens with the model they belong to, so a later model change cannot
    /// reuse a stale percentage.
    pub fn set_thread_context(
        &self,
        id: &str,
        window: Option<i64>,
        used: Option<i64>,
        model: Option<&str>,
    ) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET context_window = ?, context_used = ?, context_model = ? WHERE id = ?",
            params![window, used, model, id],
        )?;
        Ok(())
    }

    pub fn thread_context(&self, id: &str) -> Result<(Option<i64>, Option<i64>, Option<String>)> {
        let row = self
            .db
            .query_row(
                "SELECT context_window, context_used, context_model FROM threads WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.unwrap_or((None, None, None)))
    }

    pub fn remove_schedule(&self, id: &str) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute("DELETE FROM schedules WHERE id = ?", params![id])?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Removes one schedule and records the grant audit row atomically.
    pub fn remove_schedule_with_audit(&self, id: &str, event: &NewAuditEvent) -> Result<bool> {
        let created_at = now_iso();
        let tx = self.write()?;
        let changed = tx.execute("DELETE FROM schedules WHERE id = ?", params![id])?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(true)
    }

    /// Registers a project root. Re-adding one keeps its original added time
    /// and moves only the last-opened time.
    pub fn upsert_project(&self, root: &str, name: &str, now: &str) -> Result<bool> {
        let write = self.write()?;
        let inserted = write.execute(
            "INSERT OR IGNORE INTO projects (root, name, added_at, last_opened_at) VALUES (?, ?, ?, ?)",
            params![root, name, now, now],
        )? == 1;
        if !inserted {
            write.execute(
                "UPDATE projects SET last_opened_at = ? WHERE root = ?",
                params![now, root],
            )?;
        }
        write.commit()?;
        Ok(inserted)
    }

    /// Removes a registration only. Threads keep their own project root, so a
    /// project with threads remains visible after its registration is removed.
    pub fn remove_project(&self, root: &str) -> Result<bool> {
        self.write_execute("DELETE FROM projects WHERE root = ?", params![root])
            .map(|changed| changed == 1)
    }

    /// Writes a trust decision and its audit row in one transaction.
    /// `digest` None revokes both setup and terminal trust; a removed terminal
    /// approval writes its own `project.terminal_untrust` row.
    pub fn set_project_trust(
        &self,
        root: &str,
        digest: Option<&str>,
        now: &str,
        event: &NewAuditEvent,
    ) -> Result<(bool, AuditEventRow)> {
        let tx = self.write()?;
        let changed = match digest {
            Some(digest) => {
                tx.execute(
                    "INSERT INTO project_trust (root, config_sha256, trusted_at) VALUES (?, ?, ?)
                     ON CONFLICT(root) DO UPDATE SET config_sha256 = excluded.config_sha256, trusted_at = excluded.trusted_at",
                    params![root, digest, now],
                )?;
                true
            }
            None => {
                let terminal_digest = tx
                    .query_row(
                        "SELECT config_sha256 FROM project_terminal_trust WHERE root = ?",
                        params![root],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?;
                let setup =
                    tx.execute("DELETE FROM project_trust WHERE root = ?", params![root])? == 1;
                let terminal = tx.execute(
                    "DELETE FROM project_terminal_trust WHERE root = ?",
                    params![root],
                )? == 1;
                if let Some(digest) = terminal_digest {
                    let mut terminal_event = event.clone();
                    terminal_event.action = crate::audit::AuditAction::ProjectTerminalUntrust
                        .as_str()
                        .to_string();
                    terminal_event.scope = crate::audit::AuditAction::ProjectTerminalUntrust
                        .scope()
                        .to_string();
                    terminal_event.payload_digest = crate::audit::payload_digest(
                        &serde_json::json!({ "config_sha256": digest }),
                    )?;
                    terminal_event.result = "ok".to_string();
                    Self::insert_audit_event_in(&tx, &terminal_event, &now_iso())?;
                }
                setup || terminal
            }
        };
        let created_at = now_iso();
        let event_id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok((changed, Self::audit_event_row(event_id, created_at, event)))
    }

    /// Queues a trust request for a project digest. A second request from the
    /// same grant for the same pending digest returns the original row, so a
    /// retry cannot flood the queue.
    pub fn queue_trust_request(
        &self,
        project: &str,
        digest: &str,
        grant_id: &str,
        actor: &str,
        now: &str,
    ) -> Result<(TrustRequestRow, bool)> {
        let tx = self.write()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM trust_requests WHERE project = ? AND config_sha256 = ? AND grant_id = ? AND status = 'pending' ORDER BY id LIMIT 1",
                params![project, digest, grant_id],
                |row| row.get(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO trust_requests (project, config_sha256, grant_id, actor, requested_at, status) VALUES (?, ?, ?, ?, ?, 'pending')",
                    params![project, digest, grant_id, actor, now],
                )?;
                tx.last_insert_rowid()
            }
        };
        let row = trust_request_row(&tx, id)?;
        tx.commit()?;
        Ok((row, existing.is_none()))
    }

    pub fn trust_request(&self, id: i64) -> Result<TrustRequestRow> {
        trust_request_row(&self.db, id)
    }

    pub fn pending_trust_requests(&self) -> Result<Vec<TrustRequestRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, project, config_sha256, grant_id, actor, requested_at, status, decided_at, decided_by FROM trust_requests WHERE status = 'pending' ORDER BY id",
        )?;
        let rows = statement
            .query_map([], trust_request_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Decides one pending request. An approval must present the digest the
    /// caller just read from disk, so a config edited after the request cannot
    /// be trusted by a stale approval. The trust row and the audit row commit
    /// together; a denial writes only its audit row.
    pub fn decide_trust_request(
        &self,
        id: i64,
        approve: bool,
        current_digest: Option<&str>,
        decided_by: &str,
        now: &str,
        event: &NewAuditEvent,
    ) -> Result<(TrustRequestRow, AuditEventRow)> {
        let expected = if approve {
            crate::audit::AuditAction::ProjectTrust
        } else {
            crate::audit::AuditAction::ProjectTrustDenied
        };
        if event.action != expected.as_str() {
            anyhow::bail!(
                "audit action {} does not match the trust decision",
                event.action
            );
        }
        let tx = self.write()?;
        let request = trust_request_row(&tx, id)?;
        if request.status != "pending" {
            anyhow::bail!("trust request {id} is already {}", request.status);
        }
        if approve {
            let Some(current) = current_digest else {
                anyhow::bail!("approving trust request {id} needs the current config digest");
            };
            if current != request.config_sha256 {
                anyhow::bail!(
                    "the {} config changed since trust request {id} was queued; deny it and queue a new request",
                    crate::project_config::CONFIG_FILE
                );
            }
        }
        let status = if approve { "approved" } else { "denied" };
        let changed = tx.execute(
            "UPDATE trust_requests SET status = ?, decided_at = ?, decided_by = ? WHERE id = ? AND status = 'pending'",
            params![status, now, decided_by, id],
        )?;
        if changed != 1 {
            anyhow::bail!("trust request {id} is no longer pending");
        }
        if approve {
            tx.execute(
                "INSERT INTO project_trust (root, config_sha256, trusted_at) VALUES (?, ?, ?)
                 ON CONFLICT(root) DO UPDATE SET config_sha256 = excluded.config_sha256, trusted_at = excluded.trusted_at",
                params![request.project, request.config_sha256, now],
            )?;
        }
        let created_at = now_iso();
        let event_id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        let decided = trust_request_row(&tx, id)?;
        tx.commit()?;
        Ok((decided, Self::audit_event_row(event_id, created_at, event)))
    }

    /// Adds one unread notification for a thread. The caller decides when it
    /// becomes visible; opening the thread marks it read.
    pub fn add_notification(&self, thread_id: &str, kind: &str, message: &str) -> Result<i64> {
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO notifications (thread_id, kind, message, created_at) VALUES (?, ?, ?, ?)",
            params![thread_id, kind, message, now_iso()],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn unread_notifications(&self, thread_id: &str) -> Result<Vec<NotificationRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, kind, message, created_at FROM notifications WHERE thread_id = ? AND read_at IS NULL ORDER BY id",
        )?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                Ok(NotificationRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    message: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Marks every unread notification for a thread read. Returns the count.
    pub fn mark_notifications_read(&self, thread_id: &str) -> Result<usize> {
        self.write_execute(
            "UPDATE notifications SET read_at = ? WHERE thread_id = ? AND read_at IS NULL",
            params![now_iso(), thread_id],
        )
    }

    /// Skill names hidden in one project. The project root is the repository
    /// identity root, so linked worktrees share the choice.
    pub fn disabled_skills(
        &self,
        project_root: &str,
    ) -> Result<std::collections::BTreeSet<String>> {
        let mut statement = self.db.prepare(
            "SELECT name FROM project_disabled_skills WHERE project_root = ? ORDER BY name",
        )?;
        let rows = statement
            .query_map(params![project_root], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        Ok(rows)
    }

    /// Enables or disables one skill and records the choice with its audit row
    /// in one transaction.
    pub fn set_skill_disabled_with_audit(
        &self,
        project_root: &str,
        name: &str,
        disabled: bool,
        event: &NewAuditEvent,
    ) -> Result<()> {
        let created_at = now_iso();
        let tx = self.write()?;
        if disabled {
            tx.execute(
                "INSERT OR IGNORE INTO project_disabled_skills (project_root, name, created_at) VALUES (?, ?, ?)",
                params![project_root, name, created_at],
            )?;
        } else {
            tx.execute(
                "DELETE FROM project_disabled_skills WHERE project_root = ? AND name = ?",
                params![project_root, name],
            )?;
        }
        Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(())
    }

    /// Writes a terminal-only trust decision and its audit row in one
    /// transaction. The row is separate from `project_trust`, so approving a
    /// terminal command never approves the repository setup commands.
    pub fn set_project_terminal_trust(
        &self,
        root: &str,
        digest: Option<&str>,
        now: &str,
        event: &NewAuditEvent,
    ) -> Result<(bool, AuditEventRow)> {
        let tx = self.write()?;
        let changed = match digest {
            Some(digest) => {
                tx.execute(
                    "INSERT INTO project_terminal_trust (root, config_sha256, trusted_at) VALUES (?, ?, ?)
                     ON CONFLICT(root) DO UPDATE SET config_sha256 = excluded.config_sha256, trusted_at = excluded.trusted_at",
                    params![root, digest, now],
                )?;
                true
            }
            None => {
                tx.execute(
                    "DELETE FROM project_terminal_trust WHERE root = ?",
                    params![root],
                )? == 1
            }
        };
        let created_at = now_iso();
        let event_id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok((changed, Self::audit_event_row(event_id, created_at, event)))
    }

    pub fn project_terminal_trust_digest(&self, root: &str) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT config_sha256 FROM project_terminal_trust WHERE root = ?",
                params![root],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_project_trust(&self) -> Result<Vec<(String, String, String)>> {
        let mut statement = self.db.prepare(
            "SELECT root, config_sha256, trusted_at FROM project_trust ORDER BY trusted_at DESC, root ASC",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn project_trust_digest(&self, root: &str) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT config_sha256 FROM project_trust WHERE root = ?",
                params![root],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_projects(&self) -> Result<Vec<StoredProjectRow>> {
        let mut statement = self.db.prepare(
            "SELECT root, name, added_at, last_opened_at FROM projects ORDER BY last_opened_at DESC, root ASC",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(StoredProjectRow {
                    root: row.get(0)?,
                    name: row.get(1)?,
                    added_at: row.get(2)?,
                    last_opened_at: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn draft_thread(&self, input: NewThread) -> ThreadRow {
        let now = now_iso();
        let provider_key = input
            .provider_key
            .unwrap_or_else(|| input.current_provider.into());
        ThreadRow {
            id: Uuid::new_v4().to_string(),
            title: input.title,
            cwd: input.cwd,
            provider_key,
            current_provider: input.current_provider,
            model_explicit: input.current_model.is_some(),
            current_model: input.current_model,
            reasoning_effort: None,
            permission_mode: PermissionMode::Default,
            goal: None,
            goal_paused: false,
            goal_status: GoalStatus::Active,
            goal_started_at: None,
            goal_paused_at: None,
            goal_checks: 0,
            goal_last_check: None,
            session_mode: SessionMode::Single,
            pinned: false,
            pin_order_key: None,
            snoozed_at: None,
            snoozed_until: None,
            archived_at: None,
            project_root: None,
            role: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }

    /// Lists threads for a directory, accepting both the caller's path and its
    /// canonical form. A symlinked invocation path must not hide threads that
    /// were created through the real project path, or vice versa.
    pub fn list_threads_for_path(&self, cwd: &Path) -> Result<Vec<ThreadRow>> {
        self.list_threads_for_path_ordered(cwd, false)
    }

    /// Display order puts pinned threads first. Semantic resolution uses
    /// `list_threads_for_path`, which stays recency-first.
    pub fn list_threads_for_path_display(&self, cwd: &Path) -> Result<Vec<ThreadRow>> {
        self.list_threads_for_path_ordered(cwd, true)
    }

    pub fn list_threads_for_path_display_all(&self, cwd: &Path) -> Result<Vec<ThreadRow>> {
        self.list_threads_for_path_matching(cwd, true, true)
    }

    fn list_threads_for_path_ordered(
        &self,
        cwd: &Path,
        pinned_first: bool,
    ) -> Result<Vec<ThreadRow>> {
        self.list_threads_for_path_matching(cwd, pinned_first, false)
    }

    fn list_threads_for_path_matching(
        &self,
        cwd: &Path,
        pinned_first: bool,
        include_archived: bool,
    ) -> Result<Vec<ThreadRow>> {
        let canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let rows = self.list_threads_matching(None, pinned_first, include_archived)?;
        Ok(rows
            .into_iter()
            .filter(|thread| {
                let stored = Path::new(&thread.cwd);
                stored == cwd
                    || stored
                        .canonicalize()
                        .map(|stored| stored == canonical)
                        .unwrap_or(false)
            })
            .collect())
    }

    pub fn list_threads(&self, cwd: Option<&str>) -> Result<Vec<ThreadRow>> {
        self.list_threads_ordered(cwd, false)
    }

    pub fn list_threads_display(&self, cwd: Option<&str>) -> Result<Vec<ThreadRow>> {
        self.list_threads_ordered(cwd, true)
    }

    /// Includes archived threads. The default lists hide them.
    pub fn list_threads_all(&self, cwd: Option<&str>) -> Result<Vec<ThreadRow>> {
        self.list_threads_matching(cwd, false, true)
    }

    pub fn list_threads_display_all(&self, cwd: Option<&str>) -> Result<Vec<ThreadRow>> {
        self.list_threads_matching(cwd, true, true)
    }

    pub fn latest_turn_phases(&self, thread_ids: &[String]) -> Result<HashMap<String, TurnPhase>> {
        if thread_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut phases = HashMap::new();
        for chunk in thread_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let mut statement = self.db.prepare(&format!(
                "SELECT t.thread_id, t.phase FROM turns t JOIN (SELECT thread_id, MAX(turn) AS turn FROM turns WHERE thread_id IN ({placeholders}) GROUP BY thread_id) latest ON latest.thread_id = t.thread_id AND latest.turn = t.turn"
            ))?;
            let rows = statement.query_map(params_from_iter(chunk.iter()), |row| {
                let id: String = row.get(0)?;
                let phase: String = row.get(1)?;
                Ok((
                    id,
                    TurnPhase::parse(&phase).unwrap_or(TurnPhase::Unverified),
                ))
            })?;
            for row in rows {
                let (id, phase) = row?;
                phases.insert(id, phase);
            }
        }
        Ok(phases)
    }

    fn list_threads_ordered(
        &self,
        cwd: Option<&str>,
        pinned_first: bool,
    ) -> Result<Vec<ThreadRow>> {
        self.list_threads_matching(cwd, pinned_first, false)
    }

    fn list_threads_matching(
        &self,
        cwd: Option<&str>,
        pinned_first: bool,
        include_archived: bool,
    ) -> Result<Vec<ThreadRow>> {
        let order = if pinned_first {
            "pinned DESC, pin_order_key DESC, updated_at DESC, rowid DESC"
        } else {
            "updated_at DESC, rowid DESC"
        };
        let archived = if include_archived {
            ""
        } else {
            " AND archived_at IS NULL"
        };
        let mut statement = match cwd {
            Some(_cwd) => self.db.prepare(&format!(
                "SELECT {THREAD_COLUMNS} FROM threads WHERE cwd = ?{archived} ORDER BY {order}"
            ))?,
            None => self.db.prepare(&format!(
                "SELECT {THREAD_COLUMNS} FROM threads WHERE 1 = 1{archived} ORDER BY {order}"
            ))?,
        };
        let rows = match cwd {
            Some(cwd) => statement
                .query_map(params![cwd], map_thread)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            None => statement
                .query_map([], map_thread)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        };
        Ok(rows)
    }

    pub fn get_thread(&self, id: &str) -> Result<Option<ThreadRow>> {
        self.db
            .query_row(
                &format!("SELECT {THREAD_COLUMNS} FROM threads WHERE id = ?"),
                params![id],
                map_thread,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn rename_thread(&self, id: &str, title: &str) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET title = ?, updated_at = ? WHERE id = ?",
            params![title, now_iso(), id],
        )?;
        Ok(())
    }

    /// Replaces the starter title with a derived one only when the stored
    /// title is still the placeholder, so an explicit rename made after the
    /// turn-start snapshot wins. Returns whether the row changed.
    pub fn rename_thread_if_placeholder(&self, id: &str, title: &str) -> Result<bool> {
        let changed = self.write_execute(
            "UPDATE threads SET title = ?, updated_at = ? WHERE id = ? AND title = 'New thread'",
            params![title, now_iso(), id],
        )?;
        Ok(changed == 1)
    }

    /// Records a snooze in one write, so a thread never has one timestamp
    /// without the other. The end time comes from `snooze::SnoozePreset`.
    pub fn set_thread_snoozed(&self, id: &str, until: &str) -> Result<()> {
        self.set_thread_snoozed_at(id, &now_iso(), until)
    }

    pub fn set_thread_snoozed_at(&self, id: &str, snoozed_at: &str, until: &str) -> Result<()> {
        let changed = self.write_execute(
            "UPDATE threads SET snoozed_at = ?, snoozed_until = ? WHERE id = ?",
            params![snoozed_at, until, id],
        )?;
        if changed != 1 {
            anyhow::bail!("thread {id} not found");
        }
        Ok(())
    }

    /// Records a snapshot for the provider's default binding. A restart keeps
    /// the last windows the harness reported until a newer snapshot replaces
    /// them.
    pub fn save_rate_limits(
        &self,
        provider: ProviderId,
        info: &crate::types::RateLimitInfo,
    ) -> Result<()> {
        self.save_rate_limits_for(provider, None, None, info)
    }

    /// Records the snapshot with the profile and native Codex profile digest
    /// that produced it, in its own binding row, so another binding never
    /// overwrites or inherits it.
    pub fn save_rate_limits_for(
        &self,
        provider: ProviderId,
        profile: Option<&str>,
        codex_profile_digest: Option<&str>,
        info: &crate::types::RateLimitInfo,
    ) -> Result<()> {
        let profile = profile.unwrap_or("");
        let digest = codex_profile_digest.unwrap_or("");
        self.write_execute(
            "INSERT INTO provider_rate_limits (provider, profile, codex_profile_digest, info, updated_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(provider, profile, codex_profile_digest) DO UPDATE SET info = excluded.info, updated_at = excluded.updated_at",
            params![
                provider.as_str(),
                profile,
                digest,
                serde_json::to_string(info)?,
                now_iso()
            ],
        )?;
        Ok(())
    }

    /// Compares two snapshot report times as instants so mixed offsets or
    /// fractional seconds order correctly, falling back to string order when
    /// either value is not RFC 3339.
    fn reported_no_earlier(candidate: &str, reference: &str) -> bool {
        match (
            crate::snooze::parse_timestamp(candidate),
            crate::snooze::parse_timestamp(reference),
        ) {
            (Some(candidate), Some(reference)) => candidate >= reference,
            _ => candidate >= reference,
        }
    }

    /// Merges a sparse snapshot with the latest row for one binding, stores the
    /// merged result in that binding's row, and returns it. The optional live
    /// copy covers an open snapshot whose first write did not land; when both
    /// exist the later report wins and the other supplies any field it
    /// omitted, and a tie prefers the live copy because it already holds the
    /// open thread's latest merge.
    pub fn merge_rate_limits_for(
        &self,
        provider: ProviderId,
        profile: Option<&str>,
        codex_profile_digest: Option<&str>,
        info: &crate::types::RateLimitInfo,
        live_previous: Option<&crate::types::RateLimitInfo>,
    ) -> Result<crate::types::RateLimitInfo> {
        let profile = profile.unwrap_or("");
        let digest = codex_profile_digest.unwrap_or("");
        let write = self.write()?;
        let stored_previous = write
            .query_row(
                "SELECT info FROM provider_rate_limits WHERE provider = ? AND profile = ? AND codex_profile_digest = ?",
                params![provider.as_str(), profile, digest],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|json| serde_json::from_str::<crate::types::RateLimitInfo>(&json).ok());
        let previous = match (stored_previous.as_ref(), live_previous) {
            (Some(stored), Some(live)) => {
                if Self::reported_no_earlier(&live.reported_at, &stored.reported_at) {
                    Some(live.merge_sparse_update(stored))
                } else {
                    Some(stored.merge_sparse_update(live))
                }
            }
            (Some(stored), None) => Some(stored.clone()),
            (None, Some(live)) => Some(live.clone()),
            (None, None) => None,
        };
        let merged = previous
            .as_ref()
            .map(|previous| info.merge_sparse_update(previous))
            .unwrap_or_else(|| info.clone());
        write.execute(
            "INSERT INTO provider_rate_limits (provider, profile, codex_profile_digest, info, updated_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(provider, profile, codex_profile_digest) DO UPDATE SET info = excluded.info, updated_at = excluded.updated_at",
            params![
                provider.as_str(),
                profile,
                digest,
                serde_json::to_string(&merged)?,
                now_iso()
            ],
        )?;
        write.commit()?;
        Ok(merged)
    }

    pub fn load_rate_limits(&self) -> Result<HashMap<ProviderId, crate::types::RateLimitInfo>> {
        self.load_rate_limits_matching(|_| Some(RateLimitBinding::default()))
    }

    /// Loads matching snapshots together with the stored binding that matched.
    /// A caller that labels a restored copy must use this binding instead of
    /// resolving it again after the read.
    pub fn load_rate_limits_with_bindings(
        &self,
        mut expected: impl FnMut(ProviderId) -> Option<RateLimitBinding>,
    ) -> Result<HashMap<ProviderId, (RateLimitBinding, crate::types::RateLimitInfo)>> {
        let mut statement = self.db.prepare(
            "SELECT provider, info, codex_profile_digest, profile FROM provider_rate_limits",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut limits = HashMap::new();
        for row in rows {
            let (provider, info, digest, profile) = row?;
            let Some(provider) = ProviderId::parse(&provider) else {
                continue;
            };
            let stored = RateLimitBinding {
                profile,
                codex_profile_digest: (!digest.is_empty()).then_some(digest),
            };
            if expected(provider).as_ref() != Some(&stored) {
                continue;
            }
            if let Ok(info) = serde_json::from_str(&info) {
                limits.insert(provider, (stored, info));
            }
        }
        Ok(limits)
    }

    /// Loads only the snapshots whose stored profile and native Codex digest
    /// match the binding the caller expects for that provider.
    pub fn load_rate_limits_matching(
        &self,
        expected: impl Fn(ProviderId) -> Option<RateLimitBinding>,
    ) -> Result<HashMap<ProviderId, crate::types::RateLimitInfo>> {
        Ok(self
            .load_rate_limits_with_bindings(expected)?
            .into_iter()
            .map(|(provider, (_, info))| (provider, info))
            .collect())
    }

    /// Hides a thread from the default lists and the inbox. A thread with a
    /// running turn is refused: that turn is the operation claim. The check and
    /// the write share one immediate transaction, so two processes cannot both
    /// see an idle thread and archive it mid-turn.
    pub fn archive_thread(&self, id: &str) -> Result<ArchiveOutcome> {
        let transaction = self.write()?;
        let archived_at: Option<Option<String>> = transaction
            .query_row(
                "SELECT archived_at FROM threads WHERE id = ?",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        let outcome = match archived_at {
            None => ArchiveOutcome::NotFound,
            Some(Some(_)) => ArchiveOutcome::AlreadyArchived,
            Some(None) => {
                let running: i64 = transaction.query_row(
                    "SELECT COUNT(*) FROM turns WHERE thread_id = ? AND phase NOT IN ('completed', 'failed', 'interrupted', 'unverified')",
                    params![id],
                    |row| row.get(0),
                )?;
                if running > 0 {
                    ArchiveOutcome::RunningTurn
                } else {
                    transaction.execute(
                        "UPDATE threads SET archived_at = ?, snoozed_at = NULL, snoozed_until = NULL WHERE id = ?",
                        params![now_iso(), id],
                    )?;
                    ArchiveOutcome::Archived
                }
            }
        };
        transaction.commit()?;
        Ok(outcome)
    }

    pub fn unarchive_thread(&self, id: &str) -> Result<ArchiveOutcome> {
        let transaction = self.write()?;
        let archived_at: Option<Option<String>> = transaction
            .query_row(
                "SELECT archived_at FROM threads WHERE id = ?",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        let outcome = match archived_at {
            None => ArchiveOutcome::NotFound,
            Some(None) => ArchiveOutcome::NotArchived,
            Some(Some(_)) => {
                transaction.execute(
                    "UPDATE threads SET archived_at = NULL WHERE id = ?",
                    params![id],
                )?;
                ArchiveOutcome::Unarchived
            }
        };
        transaction.commit()?;
        Ok(outcome)
    }

    /// Permanently deletes a thread and every saved side chat below it, with
    /// every row those threads own. The open-work check, the deletes, and the
    /// optional audit row share one immediate transaction, so another process
    /// cannot start a turn on a thread halfway through its deletion.
    pub fn delete_thread(&self, id: &str) -> Result<DeleteOutcome> {
        self.delete_thread_in(id, None)
    }

    /// Same as `delete_thread`, and records `event` in the same transaction.
    /// A refused or missing thread records nothing.
    pub fn delete_thread_with_audit(
        &self,
        id: &str,
        event: &NewAuditEvent,
    ) -> Result<DeleteOutcome> {
        self.delete_thread_in(id, Some(event))
    }

    fn delete_thread_in(&self, id: &str, event: Option<&NewAuditEvent>) -> Result<DeleteOutcome> {
        let transaction = self.write()?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?)",
            params![id],
            |row| row.get(0),
        )?;
        if !exists {
            transaction.commit()?;
            return Ok(DeleteOutcome::NotFound);
        }

        // Saved side chats go with their source.
        let ids = Self::thread_tree_on(&transaction, id)?;

        for target in &ids {
            if let Some(work) = Self::thread_open_work_on(&transaction, target, true)? {
                transaction.commit()?;
                return Ok(DeleteOutcome::OpenWork(work));
            }
        }

        let deleted_at = now_iso();
        let mut cwds = Vec::new();
        for target in &ids {
            let cwd: Option<String> = transaction
                .query_row(
                    "SELECT cwd FROM threads WHERE id = ?",
                    params![target],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(cwd) = cwd {
                cwds.push((target.clone(), cwd));
            }
            // Remember which native transcripts this delete retired so the
            // startup scan cannot import them back as new threads.
            transaction.execute(
                "INSERT OR REPLACE INTO deleted_native_sessions (provider, native_session_id, deleted_at) SELECT provider, native_session_id, ? FROM provider_sessions WHERE thread_id = ?",
                params![deleted_at, target],
            )?;
            // Orchestration tasks keep their history; the link to a deleted
            // thread must not point at nothing.
            transaction.execute(
                "UPDATE orchestration_tasks SET thread_id = NULL WHERE thread_id = ?",
                params![target],
            )?;
            for table in [
                "turns",
                "provider_sessions",
                "thread_profiles",
                "live_replies",
                "messages",
                "review_notes",
                "review_viewed",
                "queued_messages",
                "queue_edit_drafts",
                "subagents",
                "notifications",
                "side_chats",
                "checkpoints",
                "native_rewinds",
                "usage",
                "plans",
                "idempotent_requests",
                "schedules",
                "schedule_runs",
                "pending_resumes",
                "turn_auto_continuations",
            ] {
                transaction.execute(
                    &format!("DELETE FROM {table} WHERE thread_id = ?"),
                    params![target],
                )?;
            }
            transaction.execute("DELETE FROM threads WHERE id = ?", params![target])?;
        }

        if let Some(event) = event {
            let created_at = now_iso();
            Self::insert_audit_event_in(&transaction, event, &created_at)?;
        }
        transaction.commit()?;

        // Git refs live outside the database transaction. Cleanup is best
        // effort so a deleted checkout or repository cannot keep a session
        // alive after the row is gone.
        for (target, cwd) in &cwds {
            crate::checkpoints::remove_thread_checkpoint_refs(Path::new(cwd), target);
        }

        Ok(DeleteOutcome::Deleted { ids })
    }

    /// The thread and every saved side chat below it, in walk order. A corrupt
    /// cycle cannot loop forever because already-seen ids are skipped.
    pub fn thread_tree(&self, id: &str) -> Result<Vec<String>> {
        Self::thread_tree_on(&self.db, id)
    }

    fn thread_tree_on(db: &Connection, id: &str) -> Result<Vec<String>> {
        let mut ids = vec![id.to_string()];
        let mut index = 0;
        while index < ids.len() {
            let current = ids[index].clone();
            index += 1;
            let children: Vec<String> = db
                .prepare("SELECT thread_id FROM side_chats WHERE source_thread_id = ?")?
                .query_map(params![current], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for child in children {
                if !ids.contains(&child) {
                    ids.push(child);
                }
            }
        }
        Ok(ids)
    }

    pub fn clear_thread_snooze(&self, id: &str) -> Result<bool> {
        let changed = self.write_execute(
            "UPDATE threads SET snoozed_at = NULL, snoozed_until = NULL WHERE id = ? AND (snoozed_at IS NOT NULL OR snoozed_until IS NOT NULL)",
            params![id],
        )?;
        Ok(changed == 1)
    }

    pub fn set_thread_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        let transaction = self.write()?;
        if pinned {
            let key = self.next_pin_order_key()?;
            let changed = transaction.execute(
                "UPDATE threads SET pinned = 1, pin_order_key = COALESCE(pin_order_key, ?) WHERE id = ?",
                params![key, id],
            )?;
            if changed != 1 {
                anyhow::bail!("thread {id} not found");
            }
        } else {
            let changed = transaction.execute(
                "UPDATE threads SET pinned = 0, pin_order_key = NULL WHERE id = ?",
                params![id],
            )?;
            if changed != 1 {
                anyhow::bail!("thread {id} not found");
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn move_thread_pin(&self, id: &str, cwd: &Path, up: bool) -> Result<PinMoveOutcome> {
        let candidates = path_candidates(cwd)
            .into_iter()
            .map(|candidate| candidate.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let transaction = self.write()?;
        let thread = match self.get_thread(id)? {
            Some(thread) => thread,
            None => return Ok(PinMoveOutcome::NotFound),
        };
        if !thread.pinned {
            return Ok(PinMoveOutcome::NotPinned);
        }
        let pinned = {
            let placeholders = vec!["?"; candidates.len()].join(", ");
            let mut statement = transaction.prepare(&format!(
                "SELECT {THREAD_COLUMNS} FROM threads WHERE pinned = 1 AND cwd IN ({placeholders}) ORDER BY pin_order_key DESC, updated_at DESC, rowid DESC"
            ))?;
            let rows = statement
                .query_map(params_from_iter(candidates.iter()), map_thread)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let Some(index) = pinned.iter().position(|thread| thread.id == id) else {
            return Ok(PinMoveOutcome::NotPinned);
        };
        let neighbor = if up {
            index.checked_sub(1)
        } else {
            (index + 1 < pinned.len()).then_some(index + 1)
        };
        let Some(neighbor) = neighbor else {
            return Ok(if up {
                PinMoveOutcome::AlreadyFirst
            } else {
                PinMoveOutcome::AlreadyLast
            });
        };
        let Some(current_key) = pinned[index].pin_order_key.as_deref() else {
            return Ok(PinMoveOutcome::NotFound);
        };
        let Some(neighbor_key) = pinned[neighbor].pin_order_key.as_deref() else {
            return Ok(PinMoveOutcome::NotFound);
        };
        let changed = transaction.execute(
            "UPDATE threads SET pin_order_key = ? WHERE id = ?",
            params![neighbor_key, pinned[index].id],
        )?;
        if changed != 1 {
            anyhow::bail!("thread {} not found while moving pin", pinned[index].id);
        }
        let changed = transaction.execute(
            "UPDATE threads SET pin_order_key = ? WHERE id = ?",
            params![current_key, pinned[neighbor].id],
        )?;
        if changed != 1 {
            anyhow::bail!("thread {} not found while moving pin", pinned[neighbor].id);
        }
        transaction.commit()?;
        Ok(PinMoveOutcome::Moved)
    }

    fn next_pin_order_key(&self) -> Result<String> {
        let max: Option<String> = self.db.query_row(
            "SELECT MAX(pin_order_key) FROM threads WHERE pin_order_key IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        Ok(next_pin_order_key_from(
            Utc::now(),
            max.as_deref().and_then(parse_pin_order_key),
        ))
    }

    pub fn set_thread_cwd(&self, id: &str, cwd: &str) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET cwd = ?, updated_at = ? WHERE id = ?",
            params![cwd, now_iso(), id],
        )?;
        Ok(())
    }

    /// Moves a thread to a new directory and drops every native session for
    /// it in one transaction. A provider session names a conversation tied to
    /// the old working tree, so it must not survive the move.
    pub fn move_thread_cwd(&self, id: &str, cwd: &str) -> Result<usize> {
        let project_root = crate::worktree::moved_project_root(Path::new(cwd))
            .map_err(anyhow::Error::msg)?
            .map(|path| path.to_string_lossy().to_string());
        let write = self.write()?;
        let changed = write.execute(
            "UPDATE threads SET cwd = ?, project_root = ?, updated_at = ? WHERE id = ?",
            params![cwd, project_root, now_iso(), id],
        )?;
        if changed == 0 {
            anyhow::bail!("thread {id} not found");
        }
        let cleared = write.execute(
            "DELETE FROM provider_sessions WHERE thread_id = ?",
            params![id],
        )?;
        write.commit()?;
        Ok(cleared)
    }

    pub fn set_thread_session_mode(&self, id: &str, mode: SessionMode) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET session_mode = ?, updated_at = ? WHERE id = ?",
            params![mode.as_str(), now_iso(), id],
        )?;
        Ok(())
    }

    pub fn set_thread_title(&self, id: &str, title: &str) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET title = ?, updated_at = ? WHERE id = ?",
            params![title, now_iso(), id],
        )?;
        Ok(())
    }

    pub fn set_thread_provider(
        &self,
        id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        model: Option<String>,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        let explicit = model.is_some() as i64;
        self.write_execute(
            "UPDATE threads SET current_provider = ?, current_model = ?, model_explicit = ?, context_window = CASE WHEN current_provider = ? AND current_model IS ? THEN context_window ELSE NULL END, context_used = CASE WHEN current_provider = ? AND current_model IS ? THEN context_used ELSE NULL END, context_model = CASE WHEN current_provider = ? AND current_model IS ? THEN context_model ELSE NULL END, updated_at = ? WHERE id = ?",
            params![
                provider.as_str(),
                model,
                explicit,
                provider.as_str(),
                model,
                provider.as_str(),
                model,
                provider.as_str(),
                model,
                now_iso(),
                id
            ],
        )?;
        Ok(())
    }

    /// Re-points a thread at a provider without touching its stored model or
    /// its explicit/inherited provenance, for a config update that leaves the
    /// model as it found it.
    pub fn set_thread_provider_keep_model(
        &self,
        id: &str,
        provider: impl Into<crate::types::ProviderKey>,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        self.write_execute(
            "UPDATE threads SET current_provider = ?, context_window = CASE WHEN current_provider = ? THEN context_window ELSE NULL END, context_used = CASE WHEN current_provider = ? THEN context_used ELSE NULL END, context_model = CASE WHEN current_provider = ? THEN context_model ELSE NULL END, updated_at = ? WHERE id = ?",
            params![
                provider.as_str(),
                provider.as_str(),
                provider.as_str(),
                provider.as_str(),
                now_iso(),
                id
            ],
        )?;
        Ok(())
    }

    pub fn set_thread_model(&self, id: &str, model: &str) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET current_model = ?, model_explicit = 1, context_window = CASE WHEN current_model IS ? THEN context_window ELSE NULL END, context_used = CASE WHEN current_model IS ? THEN context_used ELSE NULL END, context_model = CASE WHEN current_model IS ? THEN context_model ELSE NULL END, updated_at = ? WHERE id = ?",
            params![model, model, model, model, now_iso(), id],
        )?;
        Ok(())
    }

    /// Drops a thread's explicit model so its resolved profile/config default
    /// applies again.
    pub fn clear_thread_model(&self, id: &str) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET current_model = NULL, model_explicit = 0, updated_at = ? WHERE id = ?",
            params![now_iso(), id],
        )?;
        Ok(())
    }

    /// Pins a role and switches the thread to single mode in one write. The
    /// no-turns predicate makes the empty-thread rule atomic with the write.
    pub fn set_thread_role_pin(
        &self,
        id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        model: Option<&str>,
        effort: Option<&str>,
        role: &str,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        let explicit = model.is_some() as i64;
        let changed = self.write_execute(
            "UPDATE threads SET current_provider = ?, current_model = ?, model_explicit = ?, reasoning_effort = ?, role = ?, session_mode = 'single', context_window = NULL, context_used = NULL, context_model = NULL, updated_at = ? WHERE id = ? AND NOT EXISTS (SELECT 1 FROM turns WHERE thread_id = ?)",
            params![provider.as_str(), model, explicit, effort, role, now_iso(), id, id],
        )?;
        if changed != 1 {
            anyhow::bail!("a role can only be pinned on a thread with no turns");
        }
        Ok(())
    }

    pub fn set_thread_role(&self, id: &str, role: Option<&str>) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET role = ?, updated_at = ? WHERE id = ?",
            params![role, now_iso(), id],
        )?;
        Ok(())
    }

    pub fn set_thread_effort(&self, id: &str, effort: Option<&str>) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET reasoning_effort = ?, updated_at = ? WHERE id = ?",
            params![effort, now_iso(), id],
        )?;
        Ok(())
    }

    /// Applies a `/switch` selection as one transaction: provider, model,
    /// effort, single mode, and the profile pin move together. A failed pin
    /// write rolls back the thread row instead of leaving it half switched.
    pub fn apply_thread_switch(
        &self,
        id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        profile: &str,
        model: &str,
        effort: Option<&str>,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        let now = now_iso();
        let transaction = self.write()?;
        let changed = transaction.execute(
            "UPDATE threads SET current_provider = ?, current_model = ?, model_explicit = 1, reasoning_effort = ?, session_mode = 'single', context_window = NULL, context_used = NULL, context_model = NULL, updated_at = ? WHERE id = ?",
            params![provider.as_str(), model, effort, now, id],
        )?;
        if changed != 1 {
            anyhow::bail!("thread {id} not found");
        }
        transaction.execute(
            r#"INSERT INTO thread_profiles (thread_id, provider, profile, updated_at)
               VALUES (?, ?, ?, ?)
               ON CONFLICT (thread_id, provider) DO UPDATE SET
                 profile = excluded.profile,
                 updated_at = excluded.updated_at"#,
            params![id, provider.as_str(), profile, now],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn set_thread_permission_mode(&self, id: &str, mode: PermissionMode) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET permission_mode = ?, updated_at = ? WHERE id = ?",
            params![mode.as_str(), now_iso(), id],
        )?;
        Ok(())
    }

    /// Sets the goal and keeps its clock. The clock starts on a new objective,
    /// freezes while paused, and shifts its start forward by the paused span on
    /// resume, so elapsed time never includes a paused span. A repeated call
    /// with the same goal and pause flag leaves the clock untouched.
    pub fn set_thread_goal(&self, id: &str, goal: Option<&str>, paused: bool) -> Result<GoalClock> {
        let status = if paused {
            GoalStatus::Paused
        } else {
            GoalStatus::Active
        };
        self.set_thread_goal_status(id, goal, status)
    }

    /// Sets the goal and its lifecycle status. A provider goal frame can
    /// report blocked, limited, or complete; every non-active state freezes
    /// the clock, and returning to active shifts the start past the frozen
    /// span. A repeated state leaves the clock untouched.
    pub fn set_thread_goal_status(
        &self,
        id: &str,
        goal: Option<&str>,
        status: GoalStatus,
    ) -> Result<GoalClock> {
        let write = self.write()?;
        let stored = stored_goal_state(&write, id)?;
        let current_goal = stored.goal;
        let current_status = GoalStatus::parse(&stored.status).unwrap_or(if stored.paused != 0 {
            GoalStatus::Paused
        } else {
            GoalStatus::Active
        });
        let current_started = stored.started_at;
        let current_paused_at = stored.paused_at;
        let current_checks = stored.checks;
        let current_last_check = stored.last_check;
        if current_goal.as_deref() != goal {
            validate_goal(goal)?;
        }
        let next_status = if goal.is_some() {
            status
        } else {
            GoalStatus::Active
        };
        let now = now_iso();
        let (clock, _) = goal_clock_transition(
            current_goal.as_deref(),
            current_status,
            current_started,
            current_paused_at,
            goal,
            next_status,
            &now,
        );
        let same_goal = goal.is_some() && current_goal.as_deref() == goal;
        let next_checks = if same_goal { current_checks } else { 0 };
        let next_last_check = if same_goal { current_last_check } else { None };
        write.execute(
            "UPDATE threads SET goal = ?, goal_paused = ?, goal_status = ?, goal_started_at = ?, goal_paused_at = ?, goal_checks = ?, goal_last_check = ?, updated_at = ? WHERE id = ?",
            params![
                goal,
                i64::from(next_status.is_paused()),
                next_status.as_str(),
                clock.started_at,
                clock.paused_at,
                next_checks,
                next_last_check,
                now,
                id
            ],
        )?;
        write.commit()?;
        Ok(clock)
    }

    /// Sets the goal and records its audit row in the same transaction. The
    /// event builder sees the state inside that transaction and runs only when
    /// the stored goal or pause flag actually changes, so a failed audit insert
    /// rolls the goal update back and a no-op writes no audit row.
    pub fn set_thread_goal_with_audit<F>(
        &self,
        id: &str,
        goal: Option<&str>,
        paused: bool,
        build_event: F,
    ) -> Result<GoalUpdate>
    where
        F: FnOnce(Option<&str>, bool) -> Result<NewAuditEvent>,
    {
        let status = if paused {
            GoalStatus::Paused
        } else {
            GoalStatus::Active
        };
        self.set_thread_goal_status_with_audit(id, goal, status, build_event)
    }

    /// The status-aware form of `set_thread_goal_with_audit` for callers that
    /// know the full lifecycle state.
    pub fn set_thread_goal_status_with_audit<F>(
        &self,
        id: &str,
        goal: Option<&str>,
        status: GoalStatus,
        build_event: F,
    ) -> Result<GoalUpdate>
    where
        F: FnOnce(Option<&str>, bool) -> Result<NewAuditEvent>,
    {
        let write = self.write()?;
        let stored = stored_goal_state(&write, id)?;
        let current_goal = stored.goal;
        let current_status = GoalStatus::parse(&stored.status).unwrap_or(if stored.paused != 0 {
            GoalStatus::Paused
        } else {
            GoalStatus::Active
        });
        let current_started = stored.started_at;
        let current_paused_at = stored.paused_at;
        let current_checks = stored.checks;
        let current_last_check = stored.last_check;
        if current_goal.as_deref() != goal {
            validate_goal(goal)?;
        }
        let next_status = if goal.is_some() {
            status
        } else {
            GoalStatus::Active
        };
        let now = now_iso();
        let (clock, changed) = goal_clock_transition(
            current_goal.as_deref(),
            current_status,
            current_started,
            current_paused_at,
            goal,
            next_status,
            &now,
        );
        let same_goal = goal.is_some() && current_goal.as_deref() == goal;
        let next_checks = if same_goal { current_checks } else { 0 };
        let next_last_check = if same_goal { current_last_check } else { None };
        write.execute(
            "UPDATE threads SET goal = ?, goal_paused = ?, goal_status = ?, goal_started_at = ?, goal_paused_at = ?, goal_checks = ?, goal_last_check = ?, updated_at = ? WHERE id = ?",
            params![
                goal,
                i64::from(next_status.is_paused()),
                next_status.as_str(),
                clock.started_at,
                clock.paused_at,
                next_checks,
                next_last_check,
                now,
                id
            ],
        )?;
        if changed {
            let event = build_event(current_goal.as_deref(), current_status.is_paused())?;
            Self::insert_audit_event_in(&write, &event, &now)?;
        }
        write.commit()?;
        Ok(GoalUpdate {
            clock,
            changed,
            checks: next_checks,
            last_check: next_last_check,
        })
    }

    /// Records one goal check for the current objective. A check only counts
    /// when its label names the stored objective, matching either the full
    /// objective or Orca's shortened `... [+N chars]` label. Checks survive
    /// status changes, reset when the objective changes or clears, and a
    /// check on a completed goal reopens it to active with the same clock
    /// continuity as a resume.
    pub fn record_thread_goal_check(&self, id: &str, label: &str, reason: &str) -> Result<bool> {
        let Some(reason) = normalize_goal_check_reason(reason) else {
            return Ok(false);
        };
        let write = self.write()?;
        let row = write
            .query_row(
                "SELECT goal, goal_paused, goal_status, goal_started_at, goal_paused_at, goal_checks FROM threads WHERE id = ?",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((goal, paused, status, started, paused_at, checks)) = row else {
            return Ok(false);
        };
        let Some(goal) = goal else {
            return Ok(false);
        };
        if !goal_label_matches(label, &goal) {
            return Ok(false);
        }
        let status = GoalStatus::parse(&status).unwrap_or(if paused != 0 {
            GoalStatus::Paused
        } else {
            GoalStatus::Active
        });
        let next_status = if status == GoalStatus::Complete {
            GoalStatus::Active
        } else {
            status
        };
        let now = now_iso();
        let (clock, _) = goal_clock_transition(
            Some(&goal),
            status,
            started,
            paused_at,
            Some(&goal),
            next_status,
            &now,
        );
        write.execute(
            "UPDATE threads SET goal_paused = ?, goal_status = ?, goal_started_at = ?, goal_paused_at = ?, goal_checks = ?, goal_last_check = ?, updated_at = ? WHERE id = ?",
            params![
                i64::from(next_status.is_paused()),
                next_status.as_str(),
                clock.started_at,
                clock.paused_at,
                checks.saturating_add(1),
                reason,
                now,
                id
            ],
        )?;
        write.commit()?;
        Ok(true)
    }

    /// Records a submitted prompt for a project, keeping the newest
    /// [PROMPT_HISTORY_LIMIT] entries and skipping consecutive repeats.
    pub fn record_prompt(&self, cwd: &str, text: &str) -> Result<()> {
        let latest: Option<String> = self
            .db
            .query_row(
                "SELECT text FROM prompt_history WHERE cwd = ? ORDER BY id DESC LIMIT 1",
                params![cwd],
                |row| row.get(0),
            )
            .optional()?;
        if latest.as_deref() == Some(text) {
            return Ok(());
        }
        self.write_execute(
            "INSERT INTO prompt_history (cwd, text, created_at) VALUES (?, ?, ?)",
            params![cwd, text, now_iso()],
        )?;
        self.write_execute(
            "DELETE FROM prompt_history WHERE cwd = ? AND id NOT IN (
                 SELECT id FROM prompt_history WHERE cwd = ? ORDER BY id DESC LIMIT ?
             )",
            params![cwd, cwd, PROMPT_HISTORY_LIMIT],
        )?;
        Ok(())
    }

    /// Adds a governed memory. Project memories are scoped to one cwd; global
    /// memories apply everywhere. An identical memory is returned as-is.
    /// The remembered answer to the external-import question for a project.
    pub fn memory_import_decision(&self, project_root: &str) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT decision FROM memory_import_approvals WHERE project_root = ?1",
                [project_root],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_memory_import_decision(
        &self,
        project_root: &str,
        decision: &str,
        decided_at: &str,
    ) -> Result<()> {
        if !matches!(decision, "approved" | "declined") {
            anyhow::bail!("memory import decision must be approved or declined");
        }
        self.write_execute(
            "INSERT INTO memory_import_approvals (project_root, decision, decided_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_root) DO UPDATE SET
               decision = excluded.decision,
               decided_at = excluded.decided_at",
            rusqlite::params![project_root, decision, decided_at],
        )?;
        Ok(())
    }

    pub fn add_memory(&self, scope: &str, cwd: &str, text: &str) -> Result<i64> {
        let tx = self.write()?;
        let id = Self::insert_memory_on(&tx, scope, cwd, text)?;
        tx.commit()?;
        Ok(id)
    }

    /// Adds one memory and its audit event together, naming the new memory id
    /// as the target. A rejected event leaves no memory behind.
    pub fn add_memory_with_audit(
        &self,
        scope: &str,
        cwd: &str,
        text: &str,
        event: &NewAuditEvent,
    ) -> Result<(i64, AuditEventRow)> {
        let created_at = now_iso();
        let tx = self.write()?;
        let id = Self::insert_memory_on(&tx, scope, cwd, text)?;
        let mut event = event.clone();
        event.target = Some(id.to_string());
        let event_id = Self::insert_audit_event_in(&tx, &event, &created_at)?;
        tx.commit()?;
        Ok((id, Self::audit_event_row(event_id, created_at, &event)))
    }

    fn insert_memory_on(tx: &Connection, scope: &str, cwd: &str, text: &str) -> Result<i64> {
        let scope = scope.trim();
        if scope != "global" && scope != "project" {
            anyhow::bail!("memory scope must be global or project");
        }
        let text = text.trim();
        if text.is_empty() {
            anyhow::bail!("memory text is empty");
        }
        if text.chars().count() > MEMORY_TEXT_LIMIT {
            anyhow::bail!("memory text is longer than {MEMORY_TEXT_LIMIT} characters");
        }
        let cwd = if scope == "global" { "" } else { cwd };
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM memories WHERE scope = ? AND cwd = ?",
            params![scope, cwd],
            |row| row.get(0),
        )?;
        if count >= MEMORY_SCOPE_LIMIT {
            anyhow::bail!("memory limit reached ({MEMORY_SCOPE_LIMIT}); remove one first");
        }
        tx.execute(
            "INSERT OR IGNORE INTO memories (scope, cwd, text, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?)",
            params![scope, cwd, text, now_iso(), now_iso()],
        )?;
        let id = tx.query_row(
            "SELECT id FROM memories WHERE scope = ? AND cwd = ? AND text = ?",
            params![scope, cwd, text],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    /// Project memories for this cwd plus every global memory. Project entries
    /// come first because they are more specific.
    pub fn list_memories(&self, cwd: &str) -> Result<Vec<MemoryRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, scope, cwd, text, created_at, updated_at
             FROM memories
             WHERE scope = 'global' OR (scope = 'project' AND cwd = ?)
             ORDER BY CASE scope WHEN 'project' THEN 0 ELSE 1 END, id ASC",
        )?;
        let rows = statement
            .query_map(params![cwd], |row| {
                Ok(MemoryRow {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    cwd: row.get(2)?,
                    text: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Records a picked project file. The newest pick moves to the front and
    /// the table keeps only the most recent `RECENT_FILE_LIMIT` paths per project.
    pub fn record_recent_file(&self, project_path: &str, path: &str) -> Result<()> {
        let picked_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        let transaction = self.write()?;
        let seq: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM recent_files WHERE project_path = ?1",
            params![project_path],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO recent_files (project_path, path, picked_at, seq)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(project_path, path) DO UPDATE SET
               picked_at = excluded.picked_at,
               seq = excluded.seq",
            params![project_path, path, picked_at, seq],
        )?;
        transaction.execute(
            "DELETE FROM recent_files
             WHERE project_path = ?1 AND path NOT IN (
               SELECT path FROM recent_files
               WHERE project_path = ?1
               ORDER BY seq DESC, picked_at DESC, path ASC
               LIMIT ?2
             )",
            params![project_path, RECENT_FILE_LIMIT as i64],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Most recently picked paths for one project, newest first.
    pub fn list_recent_files(&self, project_path: &str, limit: usize) -> Result<Vec<String>> {
        let mut statement = self.db.prepare(
            "SELECT path FROM recent_files
             WHERE project_path = ?1
             ORDER BY seq DESC, picked_at DESC, path ASC
             LIMIT ?2",
        )?;
        let rows = statement
            .query_map(params![project_path, limit as i64], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// Removes recent-file rows whose project directory no longer exists.
    pub fn prune_missing_recent_projects(&self) -> Result<usize> {
        let project_paths = {
            let mut statement = self
                .db
                .prepare("SELECT DISTINCT project_path FROM recent_files")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            rows
        };
        let mut removed = 0;
        for project_path in project_paths {
            if !Path::new(&project_path).is_dir() {
                removed += self.write_execute(
                    "DELETE FROM recent_files WHERE project_path = ?",
                    params![project_path],
                )?;
            }
        }
        Ok(removed)
    }

    /// Every memory row, used by the read-only MCP `all` view.
    pub fn list_all_memories(&self) -> Result<Vec<MemoryRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, scope, cwd, text, created_at, updated_at
             FROM memories ORDER BY scope, cwd, id",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(MemoryRow {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    cwd: row.get(2)?,
                    text: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Removes a memory only when it is global or belongs to this project.
    pub fn remove_memory(&self, cwd: &str, id: i64) -> Result<bool> {
        let changed = self.write_execute(
            "DELETE FROM memories WHERE id = ? AND (scope = 'global' OR cwd = ?)",
            params![id, cwd],
        )?;
        Ok(changed > 0)
    }

    /// Removes one memory and appends its event together. A missing memory
    /// writes no event and returns `None`.
    pub fn remove_memory_with_audit(
        &self,
        cwd: &str,
        id: i64,
        event: &NewAuditEvent,
    ) -> Result<Option<AuditEventRow>> {
        let created_at = now_iso();
        let tx = self.write()?;
        let changed = tx.execute(
            "DELETE FROM memories WHERE id = ? AND (scope = 'global' OR cwd = ?)",
            params![id, cwd],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let mut event = event.clone();
        event.target = Some(id.to_string());
        let event_id = Self::insert_audit_event_in(&tx, &event, &created_at)?;
        tx.commit()?;
        Ok(Some(Self::audit_event_row(event_id, created_at, &event)))
    }

    /// Clears either the project memories for this cwd or every global memory.
    pub fn clear_memories(&self, cwd: &str, global: bool) -> Result<usize> {
        let changed = if global {
            self.write_execute("DELETE FROM memories WHERE scope = 'global'", [])?
        } else {
            self.write_execute(
                "DELETE FROM memories WHERE scope = 'project' AND cwd = ?",
                params![cwd],
            )?
        };
        Ok(changed)
    }

    /// Clears one memory scope and appends one event together. The caller sets
    /// the target to `global` or the project key before the count is known.
    pub fn clear_memories_with_audit(
        &self,
        cwd: &str,
        global: bool,
        event: &NewAuditEvent,
    ) -> Result<(usize, AuditEventRow)> {
        let created_at = now_iso();
        let tx = self.write()?;
        let changed = if global {
            tx.execute("DELETE FROM memories WHERE scope = 'global'", [])?
        } else {
            tx.execute(
                "DELETE FROM memories WHERE scope = 'project' AND cwd = ?",
                params![cwd],
            )?
        };
        let event_id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok((changed, Self::audit_event_row(event_id, created_at, event)))
    }

    /// Project prompt history, oldest first.
    pub fn list_prompt_history(&self, cwd: &str) -> Result<Vec<String>> {
        let mut statement = self
            .db
            .prepare("SELECT text FROM prompt_history WHERE cwd = ? ORDER BY id ASC")?;
        let rows = statement
            .query_map(params![cwd], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Records one executed slash command and keeps only the most recent
    /// window, so the suggestion list can prefer what this home actually uses.
    /// `seq` is a strict counter rather than a timestamp, so two commands in
    /// the same millisecond still keep their order.
    pub fn record_slash_use(&self, command: &str) -> Result<()> {
        let write = self.write()?;
        write.execute(
            "INSERT INTO slash_history (command, uses, seq)
             VALUES (?1, 1, (SELECT COALESCE(MAX(seq), 0) + 1 FROM slash_history))
             ON CONFLICT(command) DO UPDATE SET
               uses = uses + 1,
               seq = (SELECT COALESCE(MAX(seq), 0) + 1 FROM slash_history)",
            params![command],
        )?;
        write.execute(
            "DELETE FROM slash_history WHERE command NOT IN (
               SELECT command FROM slash_history ORDER BY seq DESC LIMIT 20
             )",
            [],
        )?;
        write.commit()?;
        Ok(())
    }

    /// Slash commands this home used, newest first.
    pub fn recent_slash_commands(&self) -> Result<Vec<String>> {
        let mut statement = self
            .db
            .prepare("SELECT command FROM slash_history ORDER BY seq DESC")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Saves a line-anchored review note before the user sends it. The diff
    /// fingerprint prevents a reused turn number from attaching an old note to
    /// a different diff after rewind.
    pub fn add_review_note(
        &self,
        thread_id: &str,
        turn: i64,
        note: &NewReviewNote<'_>,
    ) -> Result<i64> {
        self.write_execute(
            "INSERT INTO review_notes (thread_id, turn, path, line, added, body, diff_fingerprint, created_at, sent_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            params![thread_id, turn, note.path, note.line as i64, if note.added { 1 } else { 0 }, note.body, note.diff_fingerprint, now_iso()],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Notes that are still waiting to be sent for this exact diff.
    pub fn list_unsent_review_notes(
        &self,
        thread_id: &str,
        turn: i64,
        diff_fingerprint: &str,
    ) -> Result<Vec<ReviewNoteRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, turn, path, line, added, body, diff_fingerprint, created_at, sent_at
             FROM review_notes
             WHERE thread_id = ? AND turn = ? AND diff_fingerprint = ? AND sent_at IS NULL
             ORDER BY id",
        )?;
        let rows = statement
            .query_map(params![thread_id, turn, diff_fingerprint], map_review_note)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Records delivery without deleting the note. The text itself becomes a
    /// normal user message; this timestamp keeps a reopen from resending it.
    pub fn mark_review_notes_sent(&self, thread_id: &str, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let sent_at = now_iso();
        let tx = self.write()?;
        for id in ids {
            tx.execute(
                "UPDATE review_notes SET sent_at = ? WHERE thread_id = ? AND id = ? AND sent_at IS NULL",
                params![sent_at, thread_id, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_review_notes(&self, thread_id: &str, ids: &[i64]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self.write()?;
        for id in ids {
            tx.execute(
                "DELETE FROM review_notes WHERE thread_id = ? AND id = ?",
                params![thread_id, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Marks one file of a turn diff viewed or clears the mark. A different
    /// diff fingerprint replaces the old mark instead of inheriting it.
    pub fn set_review_viewed(
        &self,
        thread_id: &str,
        turn: i64,
        path: &str,
        diff_fingerprint: &str,
        viewed: bool,
    ) -> Result<()> {
        if viewed {
            self.write_execute(
                "INSERT INTO review_viewed (thread_id, turn, path, diff_fingerprint, viewed_at) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(thread_id, turn, path) DO UPDATE SET diff_fingerprint = excluded.diff_fingerprint, viewed_at = excluded.viewed_at",
                params![thread_id, turn, path, diff_fingerprint, now_iso()],
            )?;
        } else {
            self.write_execute(
                "DELETE FROM review_viewed WHERE thread_id = ? AND turn = ? AND path = ?",
                params![thread_id, turn, path],
            )?;
        }
        Ok(())
    }

    /// Files marked viewed for this exact turn diff.
    pub fn list_review_viewed(
        &self,
        thread_id: &str,
        turn: i64,
        diff_fingerprint: &str,
    ) -> Result<Vec<String>> {
        let mut statement = self.db.prepare(
            "SELECT path FROM review_viewed WHERE thread_id = ? AND turn = ? AND diff_fingerprint = ? ORDER BY path",
        )?;
        let rows = statement
            .query_map(params![thread_id, turn, diff_fingerprint], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }

    fn touch_thread_with(db: &Connection, id: &str) -> Result<()> {
        db.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            params![now_iso(), id],
        )?;
        Ok(())
    }

    pub fn upsert_provider_session(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        native_session_id: &str,
        model: Option<String>,
        rollout_path: Option<String>,
    ) -> Result<()> {
        self.upsert_provider_session_with_profile(
            thread_id,
            provider,
            native_session_id,
            model,
            rollout_path,
            None,
        )
    }

    /// Records the profile that opened the native session. A later turn with a
    /// different profile must clear this row instead of resuming it.
    pub fn upsert_provider_session_with_profile(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        native_session_id: &str,
        model: Option<String>,
        rollout_path: Option<String>,
        profile: Option<&str>,
    ) -> Result<()> {
        self.upsert_provider_session_with_binding(
            thread_id,
            provider,
            native_session_id,
            model,
            rollout_path,
            profile,
            None,
            None,
        )
    }

    /// Records the Baton profile and native Codex profile binding that opened
    /// this session. A later turn or native operation under a different
    /// binding must not resume it.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_provider_session_with_binding(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        native_session_id: &str,
        model: Option<String>,
        rollout_path: Option<String>,
        profile: Option<&str>,
        codex_profile: Option<&str>,
        codex_profile_digest: Option<&str>,
    ) -> Result<()> {
        let provider = provider.into();
        self.write_execute(
            r#"INSERT INTO provider_sessions (thread_id, provider, native_session_id, model, rollout_path, profile, codex_profile, codex_profile_digest, updated_at)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT (thread_id, provider) DO UPDATE SET
                 covered_turn = CASE WHEN native_session_id = excluded.native_session_id THEN covered_turn ELSE 0 END,
                 native_session_id = excluded.native_session_id,
                 model = COALESCE(excluded.model, model),
                 rollout_path = COALESCE(excluded.rollout_path, rollout_path),
                 profile = excluded.profile,
                 codex_profile = excluded.codex_profile,
                 codex_profile_digest = excluded.codex_profile_digest,
                 updated_at = excluded.updated_at"#,
            params![
                thread_id,
                provider.as_str(),
                native_session_id,
                model,
                rollout_path,
                profile,
                codex_profile,
                codex_profile_digest,
                now_iso()
            ],
        )?;
        Ok(())
    }

    pub fn set_thread_project_root(&self, id: &str, project_root: &str) -> Result<()> {
        self.write_execute(
            "UPDATE threads SET project_root = ?, updated_at = ? WHERE id = ?",
            params![project_root, now_iso(), id],
        )?;
        Ok(())
    }

    /// Pins one provider's profile for this thread. An empty name means the
    /// provider entry; a missing row means "follow the global active profile".
    pub fn set_thread_profile(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        profile: &str,
    ) -> Result<()> {
        let provider = provider.into();
        self.write_execute(
            r#"INSERT INTO thread_profiles (thread_id, provider, profile, updated_at)
               VALUES (?, ?, ?, ?)
               ON CONFLICT (thread_id, provider) DO UPDATE SET
                 profile = excluded.profile,
                 updated_at = excluded.updated_at"#,
            params![thread_id, provider.as_str(), profile, now_iso()],
        )?;
        Ok(())
    }

    /// The Baton profile a thread's provider resolves: the explicit pin
    /// (including an empty pin for the provider entry), then the profile that
    /// opened its native session, then `None` to follow the active choice.
    pub fn thread_effective_profile(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
    ) -> Result<Option<String>> {
        let provider = provider.into();
        if let Some(pin) = self.get_thread_profile(thread_id, provider.clone())? {
            return Ok(Some(pin));
        }
        Ok(self
            .get_provider_session(thread_id, provider)?
            .and_then(|session| session.profile)
            // A detached session row (`''` after its profile was deleted) is
            // not a pin; let an unpinned thread follow the global choice.
            .filter(|profile| !profile.is_empty()))
    }

    pub fn get_thread_profile(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
    ) -> Result<Option<String>> {
        let provider = provider.into();
        self.db
            .query_row(
                "SELECT profile FROM thread_profiles WHERE thread_id = ? AND provider = ?",
                params![thread_id, provider.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    /// Records the instant a provider profile becomes usable again. A later
    /// instant extends an existing cooldown, and an earlier one cannot shorten
    /// it.
    pub fn set_profile_cooldown(
        &self,
        provider: ProviderId,
        profile: &str,
        until: &str,
    ) -> Result<()> {
        self.set_profile_cooldown_for(provider, profile, None, until)
    }

    /// Records the native Codex profile digest active when the cooldown was
    /// observed. A later binding change makes this row stale for that profile.
    pub fn set_profile_cooldown_for(
        &self,
        provider: ProviderId,
        profile: &str,
        codex_profile_digest: Option<&str>,
        until: &str,
    ) -> Result<()> {
        let now = now_iso();
        self.write_execute(
            r#"INSERT INTO profile_cooldowns (provider, profile, until, updated_at, codex_profile_digest)
               VALUES (?, ?, ?, ?, ?)
               ON CONFLICT (provider, profile) DO UPDATE SET
                 until = CASE
                   WHEN profile_cooldowns.codex_profile_digest IS excluded.codex_profile_digest
                     THEN CASE
                       WHEN excluded.until > profile_cooldowns.until THEN excluded.until
                       ELSE profile_cooldowns.until
                     END
                   ELSE excluded.until
                 END,
                 updated_at = excluded.updated_at,
                 codex_profile_digest = excluded.codex_profile_digest"#,
            params![provider.as_str(), profile, until, now, codex_profile_digest],
        )?;
        Ok(())
    }

    /// The stored reset instant for one profile, or None when no cooldown row
    /// exists. Consumers format this instant so a shorter snapshot never
    /// reports a deadline earlier than the one the store enforces.
    pub fn get_profile_cooldown(
        &self,
        provider: ProviderId,
        profile: &str,
    ) -> Result<Option<String>> {
        self.get_profile_cooldown_for(provider, profile, None)
    }

    /// The stored reset instant only when the row belongs to `codex_profile_digest`.
    /// A row from another native profile is stale and reports no cooldown.
    pub fn get_profile_cooldown_for(
        &self,
        provider: ProviderId,
        profile: &str,
        codex_profile_digest: Option<&str>,
    ) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT until FROM profile_cooldowns WHERE provider = ? AND profile = ? AND codex_profile_digest IS ?",
                params![provider.as_str(), profile, codex_profile_digest],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    /// The whole cooldown row for one profile and native binding, including
    /// the instant the row was written, which reconciliation compares with a
    /// snapshot's `reported_at`.
    pub fn get_profile_cooldown_row_for(
        &self,
        provider: ProviderId,
        profile: &str,
        codex_profile_digest: Option<&str>,
    ) -> Result<Option<ProfileCooldownRow>> {
        self.db
            .query_row(
                "SELECT until, updated_at, codex_profile_digest FROM profile_cooldowns WHERE provider = ? AND profile = ? AND codex_profile_digest IS ?",
                params![provider.as_str(), profile, codex_profile_digest],
                |row| {
                    Ok(ProfileCooldownRow {
                        provider,
                        profile: profile.to_string(),
                        until: row.get(0)?,
                        updated_at: row.get(1)?,
                        codex_profile_digest: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Removes the cooldown row for one profile and native binding. A row
    /// recorded under another binding belongs to that binding and stays.
    pub fn clear_profile_cooldown_for(
        &self,
        provider: ProviderId,
        profile: &str,
        codex_profile_digest: Option<&str>,
    ) -> Result<()> {
        self.write_execute(
            "DELETE FROM profile_cooldowns WHERE provider = ? AND profile = ? AND codex_profile_digest IS ?",
            params![provider.as_str(), profile, codex_profile_digest],
        )?;
        Ok(())
    }

    pub fn clear_profile_cooldown(&self, provider: ProviderId, profile: &str) -> Result<()> {
        self.write_execute(
            "DELETE FROM profile_cooldowns WHERE provider = ? AND profile = ?",
            params![provider.as_str(), profile],
        )?;
        Ok(())
    }

    /// Marks a named profile signed out. The mark is set only when Baton saw
    /// the failure or a sign-out, and a successful turn clears it.
    pub fn mark_profile_signed_out(&self, provider: ProviderId, profile: &str) -> Result<()> {
        self.mark_profile_signed_out_for(provider, profile, None)
    }

    pub fn mark_profile_signed_out_for(
        &self,
        provider: ProviderId,
        profile: &str,
        codex_profile_digest: Option<&str>,
    ) -> Result<()> {
        self.write_execute(
            "INSERT OR REPLACE INTO profile_sign_outs (provider, profile, signed_out_at, codex_profile_digest) VALUES (?, ?, ?, ?)",
            params![provider.as_str(), profile, now_iso(), codex_profile_digest],
        )?;
        Ok(())
    }

    pub fn clear_profile_signed_out(&self, provider: ProviderId, profile: &str) -> Result<()> {
        self.write_execute(
            "DELETE FROM profile_sign_outs WHERE provider = ? AND profile = ?",
            params![provider.as_str(), profile],
        )?;
        Ok(())
    }

    /// Clears a sign-out marker only when it belongs to the same native Codex
    /// profile digest. A successful turn under one digest must not erase a
    /// sign-out recorded under another.
    pub fn clear_profile_signed_out_for(
        &self,
        provider: ProviderId,
        profile: &str,
        codex_profile_digest: Option<&str>,
    ) -> Result<()> {
        self.write_execute(
            "DELETE FROM profile_sign_outs WHERE provider = ? AND profile = ? AND codex_profile_digest IS ?",
            params![provider.as_str(), profile, codex_profile_digest],
        )?;
        Ok(())
    }

    pub fn list_profile_sign_outs(&self) -> Result<Vec<ProfileSignOutRow>> {
        let mut statement = self.db.prepare(
            "SELECT provider, profile, signed_out_at, codex_profile_digest FROM profile_sign_outs ORDER BY provider, profile",
        )?;
        let rows = statement.query_map([], |row| {
            let provider: String = row.get(0)?;
            Ok((provider, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        let mut sign_outs = Vec::new();
        for row in rows {
            let (provider, profile, signed_out_at, codex_profile_digest) = row?;
            let Some(provider) = ProviderId::parse(&provider) else {
                continue;
            };
            sign_outs.push(ProfileSignOutRow {
                provider,
                profile,
                signed_out_at,
                codex_profile_digest,
            });
        }
        Ok(sign_outs)
    }

    pub fn list_profile_cooldowns(&self) -> Result<Vec<ProfileCooldownRow>> {
        let mut statement = self.db.prepare(
            "SELECT provider, profile, until, updated_at, codex_profile_digest FROM profile_cooldowns ORDER BY provider, profile",
        )?;
        let rows = statement.query_map([], |row| {
            let provider: String = row.get(0)?;
            Ok((provider, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })?;
        let mut cooldowns = Vec::new();
        for row in rows {
            let (provider, profile, until, updated_at, codex_profile_digest) = row?;
            let Some(provider) = ProviderId::parse(&provider) else {
                continue;
            };
            cooldowns.push(ProfileCooldownRow {
                provider,
                profile,
                until,
                updated_at,
                codex_profile_digest,
            });
        }
        Ok(cooldowns)
    }

    /// The largest live reply a host publishes. The same cap applies in
    /// memory, so a long turn cannot grow either copy without bound.
    pub const MAX_LIVE_TEXT_BYTES: usize = 64 * 1024;

    /// A live reply older than this is not served: the host that wrote it is
    /// gone, so the turn can no longer be running.
    pub const LIVE_TEXT_MAX_AGE_SECONDS: i64 = 120;

    /// Publishes the partial reply for a running turn. The serve host writes
    /// it at a throttled rate so a standalone MCP reader sees the same text
    /// as a socket client.
    pub fn set_live_reply(&self, thread_id: &str, text: &str) -> Result<()> {
        let mut text = text.to_string();
        trim_live_text(&mut text);
        if text.is_empty() {
            return self.clear_live_reply(thread_id);
        }
        self.write_execute(
            r#"INSERT INTO live_replies (thread_id, text, updated_at)
               VALUES (?, ?, ?)
               ON CONFLICT (thread_id) DO UPDATE SET
                 text = excluded.text,
                 updated_at = excluded.updated_at"#,
            params![thread_id, text, now_iso()],
        )?;
        Ok(())
    }

    pub fn clear_live_reply(&self, thread_id: &str) -> Result<()> {
        self.write_execute(
            "DELETE FROM live_replies WHERE thread_id = ?",
            params![thread_id],
        )?;
        Ok(())
    }

    /// Removes every published live reply. A host calls this at startup,
    /// because no turn can still be running after it restarts.
    pub fn clear_live_replies(&self) -> Result<()> {
        self.write_execute("DELETE FROM live_replies", [])?;
        Ok(())
    }

    /// One read returns the text and the metadata a client renders with it,
    /// so a turn that starts between two queries cannot mix the rows.
    pub fn live_reply_record(&self, thread_id: &str) -> Result<Option<LiveReply>> {
        let row: Option<(String, String, String, Option<String>, i64)> = self
            .db
            .query_row(
                r#"SELECT live_replies.text, live_replies.updated_at, threads.current_provider,
                          COALESCE(
                            (SELECT model FROM messages
                             WHERE thread_id = live_replies.thread_id AND model IS NOT NULL
                             ORDER BY id DESC LIMIT 1),
                            threads.current_model
                          ),
                          COALESCE(
                            (SELECT turn FROM messages
                             WHERE thread_id = live_replies.thread_id
                             ORDER BY id DESC LIMIT 1),
                            0
                          )
                   FROM live_replies
                   JOIN threads ON threads.id = live_replies.thread_id
                   WHERE live_replies.thread_id = ?"#,
                params![thread_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((text, updated_at, provider, model, turn)) = row else {
            return Ok(None);
        };
        if text.is_empty() {
            return Ok(None);
        }
        let fresh = chrono::DateTime::parse_from_rfc3339(&updated_at)
            .map(|instant| {
                instant.timestamp()
                    >= chrono::Utc::now().timestamp() - Self::LIVE_TEXT_MAX_AGE_SECONDS
            })
            .unwrap_or(false);
        Ok(fresh.then_some(LiveReply {
            text,
            provider,
            model,
            turn,
        }))
    }

    pub fn live_reply(&self, thread_id: &str) -> Result<Option<String>> {
        Ok(self.live_reply_record(thread_id)?.map(|record| record.text))
    }

    /// Removes every reference to a deleted profile. Thread pins move to the
    /// provider entry, and native sessions opened under that profile are
    /// deleted so a later turn cannot adopt the missing account. Returns
    /// `(pins_cleared, sessions_cleared)`.
    /// Detaches a deleted profile from every thread. Pins move to the provider
    /// entry and native sessions keep their row with an empty profile, which
    /// makes the binding predicate treat them as stale so the next turn (or
    /// retry) starts a fresh native session with the handoff window.
    pub fn clear_profile_references(
        &self,
        provider: impl Into<crate::types::ProviderKey>,
        profile: &str,
    ) -> Result<(usize, usize)> {
        if profile.is_empty() {
            anyhow::bail!("an empty profile names the provider entry");
        }
        let provider = provider.into();
        let write = self.write()?;
        let pins = write.execute(
            "UPDATE thread_profiles SET profile = '', updated_at = ? WHERE provider = ? AND profile = ?",
            params![now_iso(), provider.as_str(), profile],
        )?;
        let sessions = write.execute(
            "UPDATE provider_sessions SET profile = '' WHERE provider = ? AND profile = ?",
            params![provider.as_str(), profile],
        )?;
        write.execute(
            "DELETE FROM profile_cooldowns WHERE provider = ? AND profile = ?",
            params![provider.as_str(), profile],
        )?;
        write.execute(
            "DELETE FROM profile_sign_outs WHERE provider = ? AND profile = ?",
            params![provider.as_str(), profile],
        )?;
        write.execute(
            "DELETE FROM provider_rate_limits WHERE provider = ? AND profile = ?",
            params![provider.as_str(), profile],
        )?;
        write.commit()?;
        Ok((pins, sessions))
    }

    /// Moves every thread pin and native session from one profile name to
    /// another. The new name must have no references yet, so the update cannot
    /// collide with an existing row. Returns `(pins_moved, sessions_moved)`.
    pub fn rename_profile_references(
        &self,
        provider: impl Into<crate::types::ProviderKey>,
        from: &str,
        to: &str,
    ) -> Result<(usize, usize)> {
        if from.is_empty() || to.is_empty() || from == to {
            anyhow::bail!("profile rename needs two different non-empty names");
        }
        let provider = provider.into();
        let write = self.write()?;
        let pins_at_new: i64 = write.query_row(
            "SELECT COUNT(*) FROM thread_profiles WHERE provider = ? AND profile = ?",
            params![provider.as_str(), to],
            |row| row.get(0),
        )?;
        let sessions_at_new: i64 = write.query_row(
            "SELECT COUNT(*) FROM provider_sessions WHERE provider = ? AND profile = ?",
            params![provider.as_str(), to],
            |row| row.get(0),
        )?;
        let cooldown_at_new: i64 = write.query_row(
            "SELECT COUNT(*) FROM profile_cooldowns WHERE provider = ? AND profile = ?",
            params![provider.as_str(), to],
            |row| row.get(0),
        )?;
        let sign_out_at_new: i64 = write.query_row(
            "SELECT COUNT(*) FROM profile_sign_outs WHERE provider = ? AND profile = ?",
            params![provider.as_str(), to],
            |row| row.get(0),
        )?;
        let rate_limits_at_new: i64 = write.query_row(
            "SELECT COUNT(*) FROM provider_rate_limits WHERE provider = ? AND profile = ?",
            params![provider.as_str(), to],
            |row| row.get(0),
        )?;
        if pins_at_new > 0
            || sessions_at_new > 0
            || cooldown_at_new > 0
            || sign_out_at_new > 0
            || rate_limits_at_new > 0
        {
            anyhow::bail!("profile {to} already has thread references");
        }
        let pins = write.execute(
            "UPDATE thread_profiles SET profile = ?, updated_at = ? WHERE provider = ? AND profile = ?",
            params![to, now_iso(), provider.as_str(), from],
        )?;
        let sessions = write.execute(
            "UPDATE provider_sessions SET profile = ? WHERE provider = ? AND profile = ?",
            params![to, provider.as_str(), from],
        )?;
        write.execute(
            "UPDATE profile_cooldowns SET profile = ?, updated_at = ? WHERE provider = ? AND profile = ?",
            params![to, now_iso(), provider.as_str(), from],
        )?;
        write.execute(
            "UPDATE profile_sign_outs SET profile = ? WHERE provider = ? AND profile = ?",
            params![to, provider.as_str(), from],
        )?;
        write.execute(
            "UPDATE provider_rate_limits SET profile = ? WHERE provider = ? AND profile = ?",
            params![to, provider.as_str(), from],
        )?;
        write.commit()?;
        Ok((pins, sessions))
    }

    /// Drops one provider's native session without touching the other
    /// providers or the thread's messages.
    pub fn clear_provider_session(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
    ) -> Result<()> {
        let provider = provider.into();
        self.write_execute(
            "DELETE FROM provider_sessions WHERE thread_id = ? AND provider = ?",
            params![thread_id, provider.as_str()],
        )?;
        Ok(())
    }

    /// Deletes every stored native session for one provider across all
    /// threads and returns how many rows were removed. A successful sign-out
    /// drops the credentials behind those sessions, so this keeps a later
    /// turn from resuming one.
    pub fn clear_provider_sessions_for_provider(
        &self,
        provider: impl Into<crate::types::ProviderKey>,
    ) -> Result<usize> {
        let provider = provider.into();
        self.write_execute(
            "DELETE FROM provider_sessions WHERE provider = ?",
            params![provider.as_str()],
        )
    }

    /// Records how far this provider's native session has read the thread.
    pub fn mark_provider_session_covered(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        turn: i64,
    ) -> Result<()> {
        let provider = provider.into();
        self.write_execute(
            "UPDATE provider_sessions SET covered_turn = MAX(covered_turn, ?) WHERE thread_id = ? AND provider = ?",
            params![turn, thread_id, provider.as_str()],
        )?;
        Ok(())
    }

    pub fn get_provider_session(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
    ) -> Result<Option<ProviderSessionRow>> {
        let provider = provider.into();
        self.db
            .query_row(
                "SELECT thread_id, provider, native_session_id, model, rollout_path, updated_at, covered_turn, profile, codex_profile, codex_profile_digest FROM provider_sessions WHERE thread_id = ? AND provider = ?",
                params![thread_id, provider.as_str()],
                |row| {
                    let provider: String = row.get(1)?;
                    Ok(ProviderSessionRow {
                        thread_id: row.get(0)?,
                        provider: crate::types::ProviderKey::from_stored(&provider),
                        native_session_id: row.get(2)?,
                        model: row.get(3)?,
                        rollout_path: row.get(4)?,
                        updated_at: row.get(5)?,
                        profile: row.get(7)?,
                        codex_profile: row.get(8)?,
                        codex_profile_digest: row.get(9)?,
                        covered_turn: row.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn save_plan(&self, thread_id: &str, plan: &StoredPlan) -> Result<()> {
        let entries = serde_json::to_string(&plan.entries)?;
        self.write_execute(
            r#"INSERT INTO plans (thread_id, provider, plan_id, turn_id, entries, explanation, updated_at)
               VALUES (?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT (thread_id, provider) DO UPDATE SET
                 plan_id = excluded.plan_id,
                 turn_id = excluded.turn_id,
                 entries = excluded.entries,
                 explanation = excluded.explanation,
                 updated_at = excluded.updated_at"#,
            params![
                thread_id,
                plan.provider.as_str(),
                plan.plan_id,
                plan.turn_id,
                entries,
                plan.explanation,
                now_iso()
            ],
        )?;
        Ok(())
    }

    pub fn remove_plan(&self, thread_id: &str, provider: &crate::types::ProviderKey) -> Result<()> {
        self.write_execute(
            "DELETE FROM plans WHERE thread_id = ? AND provider = ?",
            params![thread_id, provider.as_str()],
        )?;
        Ok(())
    }

    pub fn remove_plans_for_thread(&self, thread_id: &str) -> Result<()> {
        self.write_execute("DELETE FROM plans WHERE thread_id = ?", params![thread_id])?;
        Ok(())
    }

    pub fn list_plans(&self, thread_id: &str) -> Result<Vec<StoredPlan>> {
        let mut statement = self
            .db
            .prepare("SELECT provider, plan_id, turn_id, entries, explanation FROM plans WHERE thread_id = ? ORDER BY provider")?;
        let rows = statement.query_map(params![thread_id], |row| {
            let provider: String = row.get(0)?;
            let entries: String = row.get(3)?;
            Ok((provider, row.get(1)?, row.get(2)?, entries, row.get(4)?))
        })?;
        let mut plans = Vec::new();
        for row in rows {
            let (provider, plan_id, turn_id, entries, explanation) = row?;
            let provider = crate::types::ProviderKey::from_stored(&provider);
            let entries = serde_json::from_str(&entries).unwrap_or_default();
            plans.push(StoredPlan {
                provider,
                plan_id,
                turn_id,
                entries,
                explanation,
            });
        }
        Ok(plans)
    }

    pub fn list_provider_sessions(&self, thread_id: &str) -> Result<Vec<ProviderSessionRow>> {
        let mut statement = self.db.prepare(
            "SELECT thread_id, provider, native_session_id, model, rollout_path, updated_at, covered_turn, profile, codex_profile, codex_profile_digest FROM provider_sessions WHERE thread_id = ? ORDER BY provider",
        )?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                let provider: String = row.get(1)?;
                Ok(ProviderSessionRow {
                    thread_id: row.get(0)?,
                    provider: crate::types::ProviderKey::from_stored(&provider),
                    native_session_id: row.get(2)?,
                    model: row.get(3)?,
                    rollout_path: row.get(4)?,
                    updated_at: row.get(5)?,
                    profile: row.get(7)?,
                    codex_profile: row.get(8)?,
                    codex_profile_digest: row.get(9)?,
                    covered_turn: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn find_thread_by_native_session(
        &self,
        provider: ProviderId,
        native_session_id: &str,
    ) -> Result<Option<ThreadRow>> {
        self.db
            .query_row(
                &format!(
                    "SELECT {THREAD_COLUMNS_ALIASED} FROM threads t JOIN provider_sessions s ON s.thread_id = t.id WHERE s.provider = ? AND s.native_session_id = ?"
                ),
                params![provider.as_str(), native_session_id],
                |row| {
                    let provider: String = row.get(3)?;
                    let permission_mode: String = row.get(7)?;
                    let session_mode: String = row.get(10)?;
                    Ok(ThreadRow {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        cwd: row.get(2)?,
                        provider_key: crate::types::ProviderKey::from_stored(&provider),
                        current_provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Claude),
                        current_model: row.get(4)?,
                        model_explicit: row.get::<_, i64>(21)? != 0,
                        reasoning_effort: row.get(11)?,
                        permission_mode: PermissionMode::parse(&permission_mode)
                            .unwrap_or(PermissionMode::Default),
                        goal: row.get(8)?,
                        goal_paused: row.get::<_, i64>(9)? != 0,
                        goal_status: GoalStatus::parse(&row.get::<_, String>(22)?)
                            .unwrap_or_default(),
                        goal_started_at: row.get(19)?,
                        goal_paused_at: row.get(20)?,
                        goal_checks: row.get(23)?,
                        goal_last_check: row.get(24)?,
                        session_mode: SessionMode::parse(&session_mode)
                            .unwrap_or(SessionMode::Single),
                        pinned: row.get::<_, i64>(12)? != 0,
                        pin_order_key: row.get(13)?,
                        snoozed_at: row.get(14)?,
                        snoozed_until: row.get(15)?,
                        archived_at: row.get(16)?,
                        created_at: row.get(5)?,
                        updated_at: row.get(6)?,
                        project_root: row.get(17)?,
                        role: row.get(18)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Every native session key already imported or retired by a delete. All
    /// discovery surfaces treat these as known, so a deleted session cannot
    /// return through automatic import or the local session pickers. A
    /// discovery scan can snapshot this set and run without the store lock.
    pub fn native_session_keys(&self) -> Result<HashSet<(ProviderId, String)>> {
        let mut statement = self.db.prepare(
            "SELECT provider, native_session_id FROM provider_sessions
             UNION
             SELECT provider, native_session_id FROM deleted_native_sessions",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut keys = HashSet::new();
        for row in rows {
            let (provider, native_session_id) = row?;
            if let Some(provider) = ProviderId::parse(&provider) {
                keys.insert((provider, native_session_id));
            }
        }
        Ok(keys)
    }

    pub fn next_turn_number(&self, thread_id: &str) -> Result<i64> {
        let max_turn: i64 = self
            .db
            .query_row(
                "SELECT COALESCE(MAX(turn), 0) FROM messages WHERE thread_id = ?",
                params![thread_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        Ok(max_turn + 1)
    }

    fn map_turn(row: &rusqlite::Row) -> rusqlite::Result<TurnRow> {
        let provider: String = row.get(2)?;
        let phase: String = row.get(4)?;
        Ok(TurnRow {
            thread_id: row.get(0)?,
            turn: row.get(1)?,
            provider_key: crate::types::ProviderKey::from_stored(&provider),
            provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Claude),
            model: row.get(3)?,
            profile: row.get(12)?,
            phase: TurnPhase::parse(&phase).unwrap_or(TurnPhase::Unverified),
            error: row.get(5)?,
            provider_turn_id: row.get(6)?,
            started_at: row.get(7)?,
            ended_at: row.get(8)?,
            owner_pid: row.get::<_, Option<i64>>(9)?.map(|pid| pid as u32),
            owner_start: row.get(10)?,
            owner_grant_id: row.get(11)?,
        })
    }

    /// Starts or restarts the durable record for one turn.
    pub fn start_turn_record(
        &self,
        thread_id: &str,
        turn: i64,
        provider: impl Into<crate::types::ProviderKey>,
        model: Option<&str>,
    ) -> Result<()> {
        self.start_turn_record_with_profile(thread_id, turn, provider, model, None)
    }

    pub fn start_turn_record_with_profile(
        &self,
        thread_id: &str,
        turn: i64,
        provider: impl Into<crate::types::ProviderKey>,
        model: Option<&str>,
        profile: Option<&str>,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        let owner_pid = i64::from(std::process::id());
        let owner_start = crate::process::current_process_start();
        self.write_execute(
            r#"INSERT INTO turns (thread_id, turn, provider, model, profile, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start)
               VALUES (?, ?, ?, ?, ?, 'running', NULL, NULL, ?, NULL, ?, ?)
               ON CONFLICT (thread_id, turn) DO UPDATE SET
                 provider = excluded.provider,
                 model = excluded.model,
                 profile = excluded.profile,
                 phase = 'running',
                 error = NULL,
                 provider_turn_id = NULL,
                 started_at = excluded.started_at,
                 ended_at = NULL,
                 owner_pid = excluded.owner_pid,
                 owner_start = excluded.owner_start"#,
            params![
                thread_id,
                turn,
                provider.as_str(),
                model,
                profile,
                now_iso(),
                owner_pid,
                owner_start
            ],
        )?;
        Ok(())
    }

    /// Inserts a turn and its audit event in one immediate transaction. A
    /// refused or failed submission leaves neither the message, the turn row,
    /// nor the event behind.
    pub fn submit_turn_with_audit(
        &self,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        selection: TurnSelection<'_>,
        text: &str,
        drain_queued: bool,
        event: &NewAuditEvent,
    ) -> Result<(i64, AuditEventRow)> {
        let created_at = now_iso();
        let provider: crate::types::ProviderKey = provider.into();
        let tx = self.write()?;
        let turn = Self::insert_turn_on(
            &tx,
            thread_id,
            provider.clone(),
            selection,
            text,
            drain_queued,
        )?;
        let id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok((turn, Self::audit_event_row(id, created_at, event)))
    }

    /// Test seeding path without an audit event. Production submissions use
    /// `submit_turn_with_audit` so the append-only log names every turn.
    #[cfg(test)]
    pub fn submit_turn(
        &self,
        thread_id: &str,
        provider: ProviderId,
        model: Option<&str>,
        text: &str,
        drain_queued: bool,
    ) -> Result<i64> {
        let tx = self.write()?;
        let selection = TurnSelection {
            model,
            profile: None,
        };
        let turn = Self::insert_turn_on(&tx, thread_id, provider, selection, text, drain_queued)?;
        tx.commit()?;
        Ok(turn)
    }

    /// Stores an answered card's user row inside the caller's transaction.
    /// The answer belongs to the latest turn that asked; a thread with no turn
    /// row takes the next message turn under its current provider.
    fn insert_question_answer_message_on(
        tx: &Connection,
        thread_id: &str,
        text: &str,
    ) -> Result<i64> {
        let latest: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT turn, provider, model FROM turns WHERE thread_id = ? ORDER BY turn DESC LIMIT 1",
                params![thread_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (turn, provider, model) = match latest {
            Some(row) => row,
            None => {
                let (provider, model): (String, Option<String>) = tx.query_row(
                    "SELECT current_provider, current_model FROM threads WHERE id = ?",
                    params![thread_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let turn: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(turn), 0) + 1 FROM messages WHERE thread_id = ?",
                    params![thread_id],
                    |row| row.get(0),
                )?;
                (turn, provider, model)
            }
        };
        tx.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, 'user', ?, ?, ?, ?)",
            params![thread_id, turn, provider, model, text, now_iso()],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            params![now_iso(), thread_id],
        )?;
        Ok(id)
    }

    /// Inserts the user message and the running turn row, after proving no
    /// other work owns the thread. A queue drain skips only the queue guard
    /// because the caller already popped one row.
    fn insert_turn_on(
        tx: &Connection,
        thread_id: &str,
        provider: impl Into<crate::types::ProviderKey>,
        selection: TurnSelection<'_>,
        text: &str,
        drain_queued: bool,
    ) -> Result<i64> {
        let provider: crate::types::ProviderKey = provider.into();
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?)",
            params![thread_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(ThreadMissing.into());
        }
        if let Some(work) = Self::thread_open_work_on(tx, thread_id, drain_queued)? {
            return Err(SubmitRefused(work).into());
        }
        let turn: i64 = tx.query_row(
            "SELECT COALESCE(MAX(turn), 0) + 1 FROM messages WHERE thread_id = ?",
            params![thread_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, 'user', ?, ?, ?, ?)",
            params![thread_id, turn, provider.as_str(), selection.model, text, now_iso()],
        )?;
        let owner_pid = i64::from(std::process::id());
        let owner_start = crate::process::current_process_start();
        tx.execute(
            r#"INSERT INTO turns (thread_id, turn, provider, model, profile, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start)
               VALUES (?, ?, ?, ?, ?, 'running', NULL, NULL, ?, NULL, ?, ?)
               ON CONFLICT (thread_id, turn) DO UPDATE SET
                 provider = excluded.provider,
                 model = excluded.model,
                 profile = excluded.profile,
                 phase = 'running',
                 error = NULL,
                 provider_turn_id = NULL,
                 started_at = excluded.started_at,
                 ended_at = NULL,
                 owner_pid = excluded.owner_pid,
                 owner_start = excluded.owner_start"#,
            params![
                thread_id,
                turn,
                provider.as_str(),
                selection.model,
                selection.profile,
                now_iso(),
                owner_pid,
                owner_start
            ],
        )?;
        tx.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            params![now_iso(), thread_id],
        )?;
        Ok(turn)
    }

    pub fn finish_turn_record(
        &self,
        thread_id: &str,
        turn: i64,
        phase: TurnPhase,
        error: Option<&str>,
    ) -> Result<()> {
        self.write_execute(
            "UPDATE turns SET phase = ?, error = ?, ended_at = ? WHERE thread_id = ? AND turn = ?",
            params![phase.as_str(), error, now_iso(), thread_id, turn],
        )?;
        Ok(())
    }

    /// Moves an open turn between queued and running without ending it.
    pub fn set_turn_phase(&self, thread_id: &str, turn: i64, phase: TurnPhase) -> Result<()> {
        self.write_execute(
            "UPDATE turns SET phase = ?, error = NULL, ended_at = NULL WHERE thread_id = ? AND turn = ?",
            params![phase.as_str(), thread_id, turn],
        )?;
        Ok(())
    }

    pub fn set_turn_provider_id(
        &self,
        thread_id: &str,
        turn: i64,
        provider_turn_id: &str,
    ) -> Result<()> {
        self.write_execute(
            "UPDATE turns SET provider_turn_id = ? WHERE thread_id = ? AND turn = ?",
            params![provider_turn_id, thread_id, turn],
        )?;
        Ok(())
    }

    pub fn count_open_turns(&self, thread_id: Option<&str>) -> Result<usize> {
        let count: i64 = match thread_id {
            Some(thread_id) => self.db.query_row(
                "SELECT COUNT(*) FROM turns WHERE thread_id = ? AND phase IN ('queued', 'running', 'settling')",
                params![thread_id],
                |row| row.get(0),
            )?,
            None => self.db.query_row(
                "SELECT COUNT(*) FROM turns WHERE phase IN ('queued', 'running', 'settling')",
                [],
                |row| row.get(0),
            )?,
        };
        Ok(count.max(0) as usize)
    }

    /// The start stamp a live view clocks for the thread's open turn: a
    /// running or settling turn first, then the oldest queued one.
    pub fn open_turn_started_at(&self, thread_id: &str) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT started_at FROM turns WHERE thread_id = ? AND phase IN ('queued', 'running', 'settling') ORDER BY CASE WHEN phase = 'queued' THEN 1 ELSE 0 END, started_at, turn LIMIT 1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn get_turn_record(&self, thread_id: &str, turn: i64) -> Result<Option<TurnRow>> {
        self.db
            .query_row(
                "SELECT thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start, owner_grant_id, profile FROM turns WHERE thread_id = ? AND turn = ?",
                params![thread_id, turn],
                Self::map_turn,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_turn_records(&self, thread_id: &str) -> Result<Vec<TurnRow>> {
        let mut statement = self.db.prepare(
            "SELECT thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start, owner_grant_id, profile FROM turns WHERE thread_id = ? ORDER BY turn",
        )?;
        let rows = statement
            .query_map(params![thread_id], Self::map_turn)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Failed and unverified turns with the first user message of each turn.
    /// The first message is the original prompt; later user messages in the
    /// same turn are steers and are not part of a retry payload.
    pub fn list_retryable_turns(&self, thread_id: &str) -> Result<Vec<RetryableTurnRow>> {
        let mut statement = self.db.prepare(
            "SELECT t.turn, t.provider, t.model, t.phase,
                    CASE WHEN t.error IS NULL THEN NULL ELSE SUBSTR(t.error, 1, 160) END,
                    m.id, SUBSTR(m.text, 1, 240), LENGTH(m.text)
             FROM turns t
             JOIN messages m ON m.id = (
                 SELECT first.id FROM messages first
                 WHERE first.thread_id = t.thread_id AND first.turn = t.turn AND first.role = 'user'
                 ORDER BY first.id LIMIT 1
             )
             WHERE t.thread_id = ? AND t.phase IN ('failed', 'unverified')
             ORDER BY t.turn DESC",
        )?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                let provider: String = row.get(1)?;
                let phase: String = row.get(3)?;
                Ok(RetryableTurnRow {
                    turn: row.get(0)?,
                    provider: crate::types::ProviderKey::from_stored(&provider),
                    model: row.get(2)?,
                    phase: TurnPhase::parse(&phase).unwrap_or(TurnPhase::Unverified),
                    error_preview: row.get(4)?,
                    message_id: row.get(5)?,
                    prompt_preview: row.get(6)?,
                    prompt_len: row.get::<_, i64>(7)?.max(0) as usize,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The full first user message for one confirmed retry row.
    pub fn retry_prompt(
        &self,
        thread_id: &str,
        turn: i64,
        message_id: i64,
    ) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT text FROM messages WHERE id = ? AND thread_id = ? AND turn = ? AND role = 'user'",
                params![message_id, thread_id, turn],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn turn_has_user_message(&self, thread_id: &str, turn: i64) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE thread_id = ? AND turn = ? AND role = 'user')",
                params![thread_id, turn],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    /// The strongest durable reason this thread cannot start another turn.
    /// This is not a distributed lease; startup and retry reconciliation own
    /// the decision that an orchestration owner is gone.
    pub fn thread_open_work(&self, thread_id: &str) -> Result<Option<ThreadOpenWork>> {
        Self::thread_open_work_on(&self.db, thread_id, false)
    }

    fn thread_open_work_on(
        db: &Connection,
        thread_id: &str,
        allow_queued: bool,
    ) -> Result<Option<ThreadOpenWork>> {
        let (turn, queue, native_rewind, orchestration): (bool, bool, bool, bool) = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE thread_id = ?1 AND phase IN ('queued', 'running', 'settling')),
                    EXISTS(SELECT 1 FROM queued_messages WHERE thread_id = ?1),
                    EXISTS(SELECT 1 FROM native_rewinds WHERE thread_id = ?1),
                    EXISTS(SELECT 1 FROM orchestration_tasks task
                           JOIN orchestration_runs run ON run.id = task.run_id
                           WHERE task.thread_id = ?1 AND run.status = 'running')",
            params![thread_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        Ok(if turn {
            Some(ThreadOpenWork::Turn)
        } else if queue && !allow_queued {
            Some(ThreadOpenWork::Queue)
        } else if native_rewind {
            Some(ThreadOpenWork::NativeRewind)
        } else if orchestration {
            Some(ThreadOpenWork::Orchestration)
        } else {
            None
        })
    }

    /// The first thread under `root` with durable open work. A file restore
    /// rewrites a whole checkout, so it must see work that belongs to another
    /// thread in the same repository rather than only the thread being restored.
    pub fn open_work_under(&self, root: &Path) -> Result<Option<(String, ThreadOpenWork)>> {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        for thread in self.list_threads(None)? {
            let cwd = Path::new(&thread.cwd);
            let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
            if !cwd.starts_with(&root) {
                continue;
            }
            if let Some(work) = self.thread_open_work(&thread.id)? {
                return Ok(Some((thread.id, work)));
            }
        }
        Ok(None)
    }

    pub fn get_host_claim(&self) -> Result<Option<HostClaimRow>> {
        Self::get_host_claim_from(&self.db)
    }

    fn get_host_claim_from(db: &Connection) -> Result<Option<HostClaimRow>> {
        db.query_row(
            "SELECT host_id, kind, installation_id, pid, process_start, claimed_at, heartbeat_at FROM host_claim WHERE singleton = 1",
            [],
            |row| {
                Ok(HostClaimRow {
                    host_id: row.get(0)?,
                    kind: row.get(1)?,
                    installation_id: row.get(2)?,
                    pid: row.get::<_, i64>(3)?.max(0) as u32,
                    process_start: row.get(4)?,
                    claimed_at: row.get(5)?,
                    heartbeat_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub(crate) fn claim_host_row(
        &self,
        host_id: &str,
        installation_id: &str,
        pid: u32,
        process_start: &str,
        alive: &dyn Fn(u32, Option<&str>) -> bool,
    ) -> Result<HostClaimAttempt> {
        if self.host_id.as_deref() != Some(host_id) {
            anyhow::bail!("host store must be opened with open_hosted and the same host id");
        }
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        if let Some(claim) = Self::get_host_claim_from(&tx)? {
            if alive(claim.pid, Some(&claim.process_start)) {
                return Ok(HostClaimAttempt::Owned {
                    pid: claim.pid,
                    process_start: claim.process_start,
                });
            }
        }
        let turn_owners = {
            let mut statement = tx.prepare(
                "SELECT owner_pid, owner_start FROM turns WHERE phase IN ('queued', 'running', 'settling') AND owner_pid IS NOT NULL",
            )?;
            let owners = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u32,
                        row.get::<_, Option<String>>(1)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            owners
        };
        for (owner_pid, owner_start) in turn_owners {
            if alive(owner_pid, owner_start.as_deref()) {
                return Ok(HostClaimAttempt::OpenWork { pid: owner_pid });
            }
        }
        let run_owners = {
            let mut statement = tx.prepare(
                "SELECT owner_pid, owner_start FROM orchestration_runs WHERE status = 'running' AND owner_pid IS NOT NULL",
            )?;
            let owners = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u32,
                        row.get::<_, Option<String>>(1)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            owners
        };
        for (owner_pid, owner_start) in run_owners {
            if alive(owner_pid, owner_start.as_deref()) {
                return Ok(HostClaimAttempt::OpenWork { pid: owner_pid });
            }
        }
        let now = now_iso();
        tx.execute(
            r#"INSERT INTO host_claim (singleton, host_id, kind, installation_id, pid, process_start, claimed_at, heartbeat_at)
               VALUES (1, ?, 'serve', ?, ?, ?, ?, ?)
               ON CONFLICT(singleton) DO UPDATE SET
                 host_id = excluded.host_id,
                 kind = excluded.kind,
                 installation_id = excluded.installation_id,
                 pid = excluded.pid,
                 process_start = excluded.process_start,
                 claimed_at = excluded.claimed_at,
                 heartbeat_at = excluded.heartbeat_at"#,
            params![host_id, installation_id, i64::from(pid), process_start, now, now],
        )?;
        tx.commit()?;
        Ok(HostClaimAttempt::Claimed(HostClaimRow {
            host_id: host_id.to_string(),
            kind: "serve".to_string(),
            installation_id: installation_id.to_string(),
            pid,
            process_start: process_start.to_string(),
            claimed_at: now.clone(),
            heartbeat_at: now,
        }))
    }

    /// Replaces a live claim only when the caller names its exact pid and
    /// process start, and that process is still live. The takeover store must
    /// already carry the new host id. The row keeps its installation id.
    pub(crate) fn takeover_host_row(
        &self,
        new_host_id: &str,
        expected_pid: u32,
        expected_start: &str,
        pid: u32,
        process_start: &str,
    ) -> Result<TakeoverAttempt> {
        if self.host_id.as_deref() != Some(new_host_id) {
            anyhow::bail!("host store must be opened with open_hosted and the new host id");
        }
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let Some(claim) = Self::get_host_claim_from(&tx)? else {
            return Ok(TakeoverAttempt::NoClaim);
        };
        if claim.pid != expected_pid || claim.process_start != expected_start {
            return Ok(TakeoverAttempt::Changed {
                pid: claim.pid,
                process_start: claim.process_start,
            });
        }
        if !crate::process::process_identity_alive(claim.pid, Some(&claim.process_start)) {
            return Ok(TakeoverAttempt::NotLive { pid: claim.pid });
        }
        let now = now_iso();
        tx.execute(
            "UPDATE host_claim SET host_id = ?, pid = ?, process_start = ?, claimed_at = ?, heartbeat_at = ? WHERE singleton = 1",
            params![new_host_id, i64::from(pid), process_start, now, now],
        )?;
        tx.commit()?;
        Ok(TakeoverAttempt::Taken(HostClaimRow {
            host_id: new_host_id.to_string(),
            kind: claim.kind,
            installation_id: claim.installation_id,
            pid,
            process_start: process_start.to_string(),
            claimed_at: now.clone(),
            heartbeat_at: now,
        }))
    }

    /// Ends every open turn and running orchestration after a takeover claim
    /// is installed. Task rows keep their completed or failed verdicts; only
    /// queued and running work is converted.
    pub fn settle_open_work_after_takeover(&self, error: &str) -> Result<TakeoverSettlement> {
        let runs = self.list_running_orchestration_runs()?;
        let turns = self.write_execute(
            "UPDATE turns SET phase = 'unverified', error = COALESCE(error, ?), ended_at = COALESCE(ended_at, ?) WHERE phase IN ('queued', 'running', 'settling')",
            params![error, now_iso()],
        )?;
        for run in &runs {
            self.abandon_orchestration_run(&run.id, error)?;
        }
        Ok(TakeoverSettlement {
            turns,
            runs: runs.len(),
        })
    }

    pub fn release_host_claim(&self, host_id: &str) -> Result<bool> {
        let write = self.write()?;
        let changed = write.execute(
            "DELETE FROM host_claim WHERE singleton = 1 AND host_id = ?",
            params![host_id],
        )?;
        write.commit()?;
        Ok(changed == 1)
    }

    fn insert_audit_event_in(
        db: &Connection,
        event: &NewAuditEvent,
        created_at: &str,
    ) -> Result<i64> {
        db.execute(
            "INSERT INTO audit_events (actor, environment, target, thread_id, action, scope, confirmation, payload_digest, result, created_at, retention, metadata) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                event.actor,
                event.environment,
                event.target,
                event.thread_id,
                event.action,
                event.scope,
                event.confirmation,
                event.payload_digest,
                event.result,
                created_at,
                event.retention,
                event.metadata,
            ],
        )?;
        Ok(db.last_insert_rowid())
    }

    fn audit_event_row(id: i64, created_at: String, event: &NewAuditEvent) -> AuditEventRow {
        AuditEventRow {
            id,
            actor: event.actor.clone(),
            environment: event.environment.clone(),
            target: event.target.clone(),
            thread_id: event.thread_id.clone(),
            action: event.action.clone(),
            scope: event.scope.clone(),
            confirmation: event.confirmation.clone(),
            payload_digest: event.payload_digest.clone(),
            result: event.result.clone(),
            created_at,
            retention: event.retention.clone(),
            metadata: event.metadata.clone(),
        }
    }

    pub fn append_audit_event(&self, event: &NewAuditEvent) -> Result<AuditEventRow> {
        let created_at = now_iso();
        let write = self.write()?;
        let id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(Self::audit_event_row(id, created_at, event))
    }

    /// Appends an accepted audit row only when fewer than `cap` accepted rows
    /// of the same action exist since `since`. The count and insert share one
    /// immediate transaction so concurrent MCP processes cannot exceed it.
    pub fn append_start_request_within_budget(
        &self,
        event: &NewAuditEvent,
        since: &str,
        cap: u32,
    ) -> Result<StartBudgetAppend> {
        let now = now_iso();
        let tx = self.write()?;
        let used: u64 = tx.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE action = ? AND result = 'accepted' AND created_at >= ?",
            params![event.action, since],
            |row| row.get(0),
        )?;
        if used >= u64::from(cap) {
            return Ok(StartBudgetAppend::Refused { used, cap });
        }
        let event_id = Self::insert_audit_event_in(&tx, event, &now)?;
        tx.commit()?;
        Ok(StartBudgetAppend::Accepted(Box::new(
            Self::audit_event_row(event_id, now, event),
        )))
    }

    /// Counts accepted audit rows of one action since an RFC 3339 instant.
    /// The MCP start budget uses this with the UTC day start.
    pub fn count_accepted_audit_events_since(&self, action: &str, since: &str) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE action = ? AND result = 'accepted' AND created_at >= ?",
            params![action, since],
            |row| row.get(0),
        )?)
    }

    /// A small revision token for the remote event long-poll. It reads only
    /// aggregate values, so a poll never loads a thread's transcript.
    pub fn remote_event_state(&self, thread: Option<&str>) -> Result<(i64, String)> {
        if let Some(thread_id) = thread {
            let max_id: i64 = self.db.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM messages WHERE thread_id = ?",
                params![thread_id],
                |row| row.get(0),
            )?;
            let count: i64 = self.db.query_row(
                "SELECT COUNT(*) FROM messages WHERE thread_id = ?",
                params![thread_id],
                |row| row.get(0),
            )?;
            let thread_state: Option<(String, String, Option<String>, String)> = self
                .db
                .query_row(
                    "SELECT updated_at, current_provider, current_model, title FROM threads WHERE id = ?",
                    params![thread_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            let latest_turn: Option<(i64, String, Option<String>)> = self
                .db
                .query_row(
                    "SELECT turn, phase, ended_at FROM turns WHERE thread_id = ? ORDER BY turn DESC LIMIT 1",
                    params![thread_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            return Ok((max_id, format!("{count}|{thread_state:?}|{latest_turn:?}")));
        }
        let thread_count: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM threads", [], |row| row.get(0))?;
        let latest_thread: Option<String> =
            self.db
                .query_row("SELECT MAX(updated_at) FROM threads", [], |row| row.get(0))?;
        let message_count: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))?;
        let max_message: i64 =
            self.db
                .query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |row| {
                    row.get(0)
                })?;
        let turn_count: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM turns", [], |row| row.get(0))?;
        let latest_turn_end: Option<String> =
            self.db
                .query_row("SELECT MAX(ended_at) FROM turns", [], |row| row.get(0))?;
        Ok((
            max_message,
            format!(
                "{thread_count}|{latest_thread:?}|{message_count}|{turn_count}|{latest_turn_end:?}"
            ),
        ))
    }

    pub fn list_audit_events(&self, limit: usize) -> Result<Vec<AuditEventRow>> {
        let limit = limit.min(i64::MAX as usize) as i64;
        let mut statement = self.db.prepare(
            "SELECT id, actor, environment, target, thread_id, action, scope, confirmation, payload_digest, result, created_at, retention, metadata FROM audit_events ORDER BY id DESC LIMIT ?",
        )?;
        let rows = statement
            .query_map(params![limit], Self::map_audit_event)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The stored response for a replayed request. An operation mismatch on
    /// the same key is a refusal, not a replay, because returning another
    /// operation's response would be a lie.
    pub fn replay_idempotent_request(&self, key: &str, operation: &str) -> Result<Option<String>> {
        let row: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT operation, response FROM idempotent_requests WHERE key = ? AND created_at >= ?",
                params![key, idempotency_cutoff()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((stored_operation, response)) if stored_operation == operation => {
                Ok(Some(response))
            }
            Some((stored_operation, _)) => {
                anyhow::bail!("idempotency key was used for {stored_operation}, not {operation}")
            }
        }
    }

    /// Claims a key and stores its response in one transaction. Returns the
    /// stored response when another request already claimed the key.
    pub fn claim_idempotent_request(
        &self,
        key: &str,
        operation: &str,
        thread_id: &str,
        response: &str,
    ) -> Result<Option<String>> {
        let tx = self.write()?;
        tx.execute(
            "DELETE FROM idempotent_requests WHERE created_at < ?",
            params![idempotency_cutoff()],
        )?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT operation, response FROM idempotent_requests WHERE key = ?",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((stored_operation, stored_response)) = row {
            tx.commit()?;
            if stored_operation == operation {
                return Ok(Some(stored_response));
            }
            anyhow::bail!("idempotency key was used for {stored_operation}, not {operation}");
        }
        tx.execute(
            "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?, ?, ?, ?, ?)",
            params![key, operation, thread_id, response, now_iso()],
        )?;
        tx.commit()?;
        Ok(None)
    }

    /// Releases a claim whose request never reached the engine.
    pub fn forget_idempotent_request(&self, key: &str, operation: &str) -> Result<()> {
        self.write_execute(
            "DELETE FROM idempotent_requests WHERE key = ? AND operation = ?",
            params![key, operation],
        )?;
        Ok(())
    }

    fn insert_grant_in(db: &Connection, grant: &GrantRow) -> Result<()> {
        db.execute(
            "INSERT INTO grants (grant_id, installation_id, secret_hash, scopes, permission_ceiling, project_allowlist, issued_at, expires_at, revoked_at, label) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                grant.grant_id,
                grant.installation_id,
                grant.secret_hash,
                serde_json::to_string(&grant.scopes)?,
                grant.permission_ceiling,
                serde_json::to_string(&grant.project_allowlist)?,
                grant.issued_at,
                grant.expires_at,
                grant.revoked_at,
                grant.label,
            ],
        )?;
        Ok(())
    }

    pub fn insert_grant(&self, grant: &GrantRow) -> Result<()> {
        let write = self.write()?;
        Self::insert_grant_in(&write, grant)?;
        write.commit()?;
        Ok(())
    }

    /// A grant row and its audit event commit together. If the audit event is
    /// rejected, the grant does not exist.
    pub fn insert_grant_with_audit(
        &self,
        grant: &GrantRow,
        event: &NewAuditEvent,
    ) -> Result<AuditEventRow> {
        let created_at = now_iso();
        let write = self.write()?;
        Self::insert_grant_in(&write, grant)?;
        let id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(Self::audit_event_row(id, created_at, event))
    }

    pub fn list_grant_rows(&self) -> Result<Vec<GrantRow>> {
        let mut statement = self.db.prepare(
            "SELECT grant_id, installation_id, secret_hash, scopes, permission_ceiling, project_allowlist, issued_at, expires_at, revoked_at, label FROM grants ORDER BY issued_at, rowid",
        )?;
        let rows = statement
            .query_map([], Self::map_grant)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn find_grant_row(&self, grant_id: &str) -> Result<Option<GrantRow>> {
        self.db
            .query_row(
                "SELECT grant_id, installation_id, secret_hash, scopes, permission_ceiling, project_allowlist, issued_at, expires_at, revoked_at, label FROM grants WHERE grant_id = ?",
                params![grant_id],
                Self::map_grant,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn revoke_grant_row(&self, grant_id: &str) -> Result<bool> {
        let changed = self.write_execute(
            "UPDATE grants SET revoked_at = COALESCE(revoked_at, ?) WHERE grant_id = ?",
            params![now_iso(), grant_id],
        )?;
        Ok(changed == 1)
    }

    /// Revoking a present grant and its audit event commit together. A missing
    /// grant writes no event and returns `None`.
    pub fn revoke_grant_row_with_audit(
        &self,
        grant_id: &str,
        event: &NewAuditEvent,
    ) -> Result<Option<AuditEventRow>> {
        let created_at = now_iso();
        let write = self.write()?;
        let changed = write.execute(
            "UPDATE grants SET revoked_at = COALESCE(revoked_at, ?) WHERE grant_id = ?",
            params![created_at, grant_id],
        )?;
        if changed == 0 {
            write.commit()?;
            return Ok(None);
        }
        let id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(Some(Self::audit_event_row(id, created_at, event)))
    }

    /// Extends one live grant's expiry and commits its audit event together.
    /// The stored window is never shortened, the secret hash is untouched, and
    /// a missing or revoked grant writes neither a change nor an event.
    pub fn renew_grant_row_with_audit(
        &self,
        grant_id: &str,
        requested_expires_at: &str,
        event: &NewAuditEvent,
    ) -> Result<RenewGrantOutcome> {
        let created_at = now_iso();
        let write = self.write()?;
        let row = write
            .query_row(
                "SELECT grant_id, installation_id, secret_hash, scopes, permission_ceiling, project_allowlist, issued_at, expires_at, revoked_at, label FROM grants WHERE grant_id = ?",
                params![grant_id],
                Self::map_grant,
            )
            .optional()?;
        let Some(mut row) = row else {
            write.commit()?;
            return Ok(RenewGrantOutcome::Missing);
        };
        if row.revoked_at.is_some() {
            write.commit()?;
            return Ok(RenewGrantOutcome::Revoked);
        }
        let previous_expires_at = row.expires_at.clone();
        row.expires_at = later_expiry(&previous_expires_at, requested_expires_at);
        write.execute(
            "UPDATE grants SET expires_at = ? WHERE grant_id = ?",
            params![row.expires_at, grant_id],
        )?;
        let id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(RenewGrantOutcome::Renewed(Box::new(RenewedGrant {
            previous_expires_at,
            grant: row.summary(),
            event: Self::audit_event_row(id, created_at, event),
        })))
    }

    /// Grants one browser origin and commits the audit row in the same
    /// transaction, so a grant can never exist without its record.
    pub fn grant_browser_origin_with_audit(
        &self,
        origin: &str,
        event: &NewAuditEvent,
    ) -> Result<()> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "INSERT INTO browser_tab_grants (origin, created_at, revoked_at) VALUES (?, ?, NULL) \
             ON CONFLICT(origin) DO UPDATE SET created_at = excluded.created_at, revoked_at = NULL",
            params![origin, created_at],
        )?;
        Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(())
    }

    /// Revokes one live browser origin and commits the audit row. Returns
    /// false when the origin was not granted.
    pub fn revoke_browser_origin_with_audit(
        &self,
        origin: &str,
        event: &NewAuditEvent,
    ) -> Result<bool> {
        let created_at = now_iso();
        let write = self.write()?;
        let changed = write.execute(
            "UPDATE browser_tab_grants SET revoked_at = ? \
             WHERE origin = ? AND revoked_at IS NULL",
            params![created_at, origin],
        )?;
        if changed == 0 {
            write.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(true)
    }

    pub fn browser_origin_granted(&self, origin: &str) -> Result<bool> {
        let found = self
            .db
            .query_row(
                "SELECT 1 FROM browser_tab_grants WHERE origin = ? AND revoked_at IS NULL",
                params![origin],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn list_browser_origins(&self) -> Result<Vec<String>> {
        let mut statement = self.db.prepare(
            "SELECT origin FROM browser_tab_grants WHERE revoked_at IS NULL ORDER BY origin",
        )?;
        let rows = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn insert_tab_action_with_audit(
        &self,
        id: &str,
        kind: &str,
        payload: &serde_json::Value,
        event: &NewAuditEvent,
    ) -> Result<()> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "INSERT INTO browser_tab_actions (id, kind, payload, created_at) VALUES (?, ?, ?, ?)",
            params![id, kind, payload.to_string(), created_at],
        )?;
        Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(())
    }

    pub fn complete_tab_action_with_audit(
        &self,
        id: &str,
        result: &serde_json::Value,
        undo: &serde_json::Value,
        event: &NewAuditEvent,
    ) -> Result<bool> {
        let created_at = now_iso();
        let write = self.write()?;
        let changed = write.execute(
            "UPDATE browser_tab_actions \
             SET result = ?, undo_payload = ?, completed_at = ? \
             WHERE id = ? AND completed_at IS NULL",
            params![result.to_string(), undo.to_string(), created_at, id],
        )?;
        if changed == 0 {
            write.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(true)
    }

    pub fn tab_action_for_undo(&self, id: &str) -> Result<Option<(String, serde_json::Value)>> {
        let row = self
            .db
            .query_row(
                "SELECT kind, undo_payload FROM browser_tab_actions \
                 WHERE id = ? AND completed_at IS NOT NULL AND undone_at IS NULL",
                params![id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        Ok(row.map(|(kind, undo)| {
            let undo = undo
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_else(|| serde_json::json!({}));
            (kind, undo)
        }))
    }

    pub fn mark_tab_action_undone_with_audit(
        &self,
        id: &str,
        result: &serde_json::Value,
        event: &NewAuditEvent,
    ) -> Result<bool> {
        let created_at = now_iso();
        let write = self.write()?;
        let changed = write.execute(
            "UPDATE browser_tab_actions SET undone_at = ?, result = ? \
             WHERE id = ? AND undone_at IS NULL",
            params![created_at, result.to_string(), id],
        )?;
        if changed == 0 {
            write.commit()?;
            return Ok(false);
        }
        Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(true)
    }

    fn map_audit_event(row: &rusqlite::Row) -> rusqlite::Result<AuditEventRow> {
        Ok(AuditEventRow {
            id: row.get(0)?,
            actor: row.get(1)?,
            environment: row.get(2)?,
            target: row.get(3)?,
            thread_id: row.get(4)?,
            action: row.get(5)?,
            scope: row.get(6)?,
            confirmation: row.get(7)?,
            payload_digest: row.get(8)?,
            result: row.get(9)?,
            created_at: row.get(10)?,
            retention: row.get(11)?,
            metadata: row.get(12)?,
        })
    }

    fn map_grant(row: &rusqlite::Row) -> rusqlite::Result<GrantRow> {
        let scopes: String = row.get(3)?;
        let allowlist: String = row.get(5)?;
        // A corrupt list fails closed to no scopes rather than granting
        // authority the row does not describe.
        Ok(GrantRow {
            grant_id: row.get(0)?,
            installation_id: row.get(1)?,
            secret_hash: row.get(2)?,
            scopes: serde_json::from_str(&scopes).unwrap_or_default(),
            permission_ceiling: row.get(4)?,
            project_allowlist: serde_json::from_str(&allowlist).unwrap_or_default(),
            issued_at: row.get(6)?,
            expires_at: row.get(7)?,
            revoked_at: row.get(8)?,
            label: row.get(9)?,
        })
    }

    /// A process that starts after a crash must not show a running turn as
    /// live. Mark unfinished turns in this project as unverified, but leave a
    /// turn alone while its recorded owner is still alive with the same start
    /// identity. Ownerless and reused-PID rows are settled.
    pub fn reconcile_running_turns(&self, cwd: Option<&str>) -> Result<Vec<TurnRow>> {
        let rows = match cwd {
            Some(cwd) => {
                let mut statement = self.db.prepare(
                    "SELECT tu.thread_id, tu.turn, tu.provider, tu.model, tu.phase, tu.error, tu.provider_turn_id, tu.started_at, tu.ended_at, tu.owner_pid, tu.owner_start, tu.owner_grant_id, tu.profile
                     FROM turns tu JOIN threads t ON t.id = tu.thread_id
                     WHERE t.cwd = ? AND tu.phase IN ('queued', 'running', 'settling') ORDER BY tu.started_at",
                )?;
                let rows = statement
                    .query_map(params![cwd], Self::map_turn)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            }
            None => {
                let mut statement = self.db.prepare(
                    "SELECT thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start, owner_grant_id, profile
                     FROM turns WHERE phase IN ('queued', 'running', 'settling') ORDER BY started_at",
                )?;
                let rows = statement
                    .query_map([], Self::map_turn)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            }
        };
        let mut settled = Vec::new();
        for row in rows {
            if row.owner_pid.is_some_and(|pid| {
                crate::process::process_identity_alive(pid, row.owner_start.as_deref())
            }) {
                continue;
            }
            let changed = self.write_execute(
                "UPDATE turns SET phase = 'unverified', error = COALESCE(error, 'baton exited before the turn settled'), ended_at = ? WHERE thread_id = ? AND turn = ? AND phase IN ('queued', 'running', 'settling') AND owner_pid IS ? AND owner_start IS ?",
                params![
                    now_iso(),
                    row.thread_id,
                    row.turn,
                    row.owner_pid.map(i64::from),
                    row.owner_start.as_deref()
                ],
            )?;
            if changed == 1 {
                settled.push(row);
            }
        }
        Ok(settled)
    }

    /// Claims the one automatic continuation allowed for a turn. Returns true
    /// only for the first caller, so a crash loop cannot resubmit forever.
    pub fn claim_auto_continuation(&self, thread_id: &str, turn: i64) -> Result<bool> {
        let changed = self.write_execute(
            "INSERT OR IGNORE INTO turn_auto_continuations (thread_id, turn, created_at) VALUES (?, ?, ?)",
            params![thread_id, turn, now_iso()],
        )?;
        Ok(changed == 1)
    }

    pub fn auto_continuation_claimed(&self, thread_id: &str, turn: i64) -> Result<bool> {
        let found = self
            .db
            .query_row(
                "SELECT 1 FROM turn_auto_continuations WHERE thread_id = ? AND turn = ?",
                params![thread_id, turn],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// The newest thread in one directory whose latest turn was interrupted by
    /// a dead owner and has not already been auto-continued.
    pub fn interrupted_thread_for_cwd(&self, cwd: &str) -> Result<Option<ThreadRow>> {
        for thread in self.list_threads_for_path(std::path::Path::new(cwd))? {
            let Ok(records) = self.list_turn_records(&thread.id) else {
                continue;
            };
            let Some(latest) = records.last() else {
                continue;
            };
            let interrupted = match latest.phase {
                TurnPhase::Unverified => {
                    latest.error.as_deref() == Some("baton exited before the turn settled")
                }
                TurnPhase::Queued | TurnPhase::Running | TurnPhase::Settling => {
                    latest.owner_pid.is_some_and(|pid| {
                        !crate::process::process_identity_alive(pid, latest.owner_start.as_deref())
                    })
                }
                _ => false,
            };
            if interrupted && !self.auto_continuation_claimed(&thread.id, latest.turn)? {
                return Ok(Some(thread));
            }
        }
        Ok(None)
    }

    /// Records a provider child so a later baton process can identify and reap
    /// it if this process exits without disposing it. The command line is the
    /// identity check: a reused PID with a different command must never be
    /// killed.
    pub fn record_provider_process(&self, process: &ProviderProcess<'_>) -> Result<()> {
        let ProviderProcess {
            pid,
            provider,
            port,
            command,
            process_start,
            cwd,
            owner_pid,
            owner_start,
            host_id,
        } = *process;
        self.write_execute(
            r#"INSERT INTO provider_processes (pid, provider, port, command, process_start, cwd, owner_pid, owner_start, host_id, started_at)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT(pid) DO UPDATE SET
                 provider = excluded.provider,
                 port = excluded.port,
                 command = excluded.command,
                 process_start = excluded.process_start,
                 cwd = excluded.cwd,
                 owner_pid = excluded.owner_pid,
                 owner_start = excluded.owner_start,
                 host_id = excluded.host_id,
                 started_at = excluded.started_at"#,
            params![
                pid,
                provider.as_str(),
                port,
                command,
                process_start,
                cwd,
                owner_pid,
                owner_start,
                host_id,
                now_iso()
            ],
        )?;
        Ok(())
    }

    pub fn remove_provider_process(&self, pid: u32) -> Result<()> {
        self.write_execute("DELETE FROM provider_processes WHERE pid = ?", params![pid])?;
        Ok(())
    }

    pub fn list_provider_processes(&self) -> Result<Vec<ProviderProcessRow>> {
        let mut statement = self.db.prepare(
            "SELECT pid, provider, port, command, process_start, cwd, owner_pid, owner_start, host_id, started_at
             FROM provider_processes ORDER BY started_at, pid",
        )?;
        let rows = statement
            .query_map([], |row| {
                let provider: String = row.get(1)?;
                Ok(ProviderProcessRow {
                    pid: row.get::<_, i64>(0)?.max(0) as u32,
                    provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Claude),
                    port: row
                        .get::<_, Option<i64>>(2)?
                        .map(|port| port.clamp(0, u16::MAX as i64) as u16),
                    command: row.get(3)?,
                    process_start: row.get(4)?,
                    cwd: row.get(5)?,
                    owner_pid: row.get::<_, i64>(6)?.max(0) as u32,
                    owner_start: row.get(7)?,
                    host_id: row.get(8)?,
                    started_at: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn enqueue_message(&self, thread_id: &str, text: &str) -> Result<()> {
        self.write_execute(
            "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, ?, ?)",
            params![thread_id, text, now_iso()],
        )?;
        Ok(())
    }

    /// Enqueues one follow-up and its audit event in one transaction, so a
    /// queued message always has a `queue.add` row.
    pub fn enqueue_message_with_audit(
        &self,
        thread_id: &str,
        text: &str,
        event: &NewAuditEvent,
    ) -> Result<AuditEventRow> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, ?, ?)",
            params![thread_id, text, created_at],
        )?;
        let id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(Self::audit_event_row(id, created_at, event))
    }

    /// Enqueues one follow-up with its audit row and an idempotency claim in
    /// one transaction. A replay returns the stored response and adds nothing.
    pub fn enqueue_message_with_audit_idempotent(
        &self,
        thread_id: &str,
        text: &str,
        key: &str,
        operation: &str,
        response: &str,
        event: &NewAuditEvent,
    ) -> Result<QueueAddOutcome> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "DELETE FROM idempotent_requests WHERE created_at < ?",
            params![idempotency_cutoff()],
        )?;
        let stored: Option<(String, String)> = write
            .query_row(
                "SELECT operation, response FROM idempotent_requests WHERE key = ?",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((stored_operation, stored_response)) = stored {
            write.commit()?;
            return if stored_operation == operation {
                Ok(QueueAddOutcome::Replayed(stored_response))
            } else {
                Ok(QueueAddOutcome::Conflict(format!(
                    "idempotency key was used for {stored_operation}, not {operation}"
                )))
            };
        }
        write.execute(
            "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, ?, ?)",
            params![thread_id, text, created_at],
        )?;
        let queue_id = write.last_insert_rowid();
        let audit_id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.execute(
            "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?, ?, ?, ?, ?)",
            params![key, operation, thread_id, response, created_at],
        )?;
        write.commit()?;
        Ok(QueueAddOutcome::Added {
            id: queue_id,
            event: Box::new(Self::audit_event_row(audit_id, created_at, event)),
        })
    }

    pub fn list_queued_messages(&self, thread_id: &str) -> Result<Vec<String>> {
        let mut statement = self
            .db
            .prepare("SELECT text FROM queued_messages WHERE thread_id = ? ORDER BY id")?;
        let rows = statement
            .query_map(params![thread_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }

    pub fn list_queued_message_entries(&self, thread_id: &str) -> Result<Vec<QueuedMessage>> {
        let mut statement = self
            .db
            .prepare("SELECT id, text FROM queued_messages WHERE thread_id = ? ORDER BY id")?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                Ok(QueuedMessage {
                    id: row.get(0)?,
                    text: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Deletes one queued message by stable id, appends its audit event, and
    /// claims the request key in one transaction. A missing id writes nothing.
    /// A replay returns the stored success body even though the row is gone.
    pub fn delete_queued_message_with_audit(
        &self,
        thread_id: &str,
        id: i64,
        key: &str,
        operation: &str,
        response: &str,
        event: &NewAuditEvent,
    ) -> Result<QueueDeleteOutcome> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "DELETE FROM idempotent_requests WHERE created_at < ?",
            params![idempotency_cutoff()],
        )?;
        let stored: Option<(String, String)> = write
            .query_row(
                "SELECT operation, response FROM idempotent_requests WHERE key = ?",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((stored_operation, stored_response)) = stored {
            write.commit()?;
            return if stored_operation == operation {
                Ok(QueueDeleteOutcome::Replayed(stored_response))
            } else {
                Ok(QueueDeleteOutcome::Conflict(format!(
                    "idempotency key was used for {stored_operation}, not {operation}"
                )))
            };
        }
        let text: Option<String> = write
            .query_row(
                "SELECT text FROM queued_messages WHERE id = ? AND thread_id = ?",
                params![id, thread_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(text) = text else {
            write.commit()?;
            return Ok(QueueDeleteOutcome::Missing);
        };
        write.execute(
            "DELETE FROM queued_messages WHERE id = ? AND thread_id = ?",
            params![id, thread_id],
        )?;
        let audit_id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.execute(
            "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?, ?, ?, ?, ?)",
            params![key, operation, thread_id, response, created_at],
        )?;
        write.commit()?;
        Ok(QueueDeleteOutcome::Deleted {
            message: QueuedMessage { id, text },
            event: Box::new(Self::audit_event_row(audit_id, created_at, event)),
        })
    }

    /// Updates one queued follow-up by id, clears any stale edit draft for it,
    /// writes the audit row, and claims the request key in one transaction.
    pub fn edit_queued_message_with_audit(
        &self,
        params: &QueueEditParams<'_>,
        event: &NewAuditEvent,
    ) -> Result<QueueEditOutcome> {
        let QueueEditParams {
            thread_id,
            id,
            new_text,
            key,
            operation,
            response,
        } = *params;
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "DELETE FROM idempotent_requests WHERE created_at < ?",
            params![idempotency_cutoff()],
        )?;
        let stored: Option<(String, String)> = write
            .query_row(
                "SELECT operation, response FROM idempotent_requests WHERE key = ?",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((stored_operation, stored_response)) = stored {
            write.commit()?;
            return if stored_operation == operation {
                Ok(QueueEditOutcome::Replayed(stored_response))
            } else {
                Ok(QueueEditOutcome::Conflict(format!(
                    "idempotency key was used for {stored_operation}, not {operation}"
                )))
            };
        }
        let existing: Option<String> = write
            .query_row(
                "SELECT text FROM queued_messages WHERE id = ? AND thread_id = ?",
                params![id, thread_id],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_none() {
            write.commit()?;
            return Ok(QueueEditOutcome::Missing);
        }
        write.execute(
            "UPDATE queued_messages SET text = ? WHERE id = ? AND thread_id = ?",
            params![new_text, id, thread_id],
        )?;
        write.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ? AND queue_id = ?",
            params![thread_id, id],
        )?;
        let audit_id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.execute(
            "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?, ?, ?, ?, ?)",
            params![key, operation, thread_id, response, created_at],
        )?;
        write.commit()?;
        Ok(QueueEditOutcome::Edited {
            message: QueuedMessage {
                id,
                text: new_text.to_string(),
            },
            event: Box::new(Self::audit_event_row(audit_id, created_at, event)),
        })
    }

    /// Removes and returns the oldest queued message for a thread.
    pub fn pop_queued_message(&self, thread_id: &str) -> Result<Option<String>> {
        let tx = self.write()?;
        let text: Option<String> = tx
            .query_row(
                "SELECT text FROM queued_messages WHERE thread_id = ? ORDER BY id LIMIT 1",
                params![thread_id],
                |row| row.get(0),
            )
            .optional()?;
        if text.is_some() {
            tx.execute(
                "DELETE FROM queued_messages WHERE id = (
                    SELECT id FROM queued_messages WHERE thread_id = ? ORDER BY id LIMIT 1
                 )",
                params![thread_id],
            )?;
        }
        tx.commit()?;
        Ok(text)
    }

    /// Removes and returns the queued message at `index`, counted from zero.
    pub fn take_queued_message(&self, thread_id: &str, index: usize) -> Result<Option<String>> {
        let tx = self.write()?;
        let id: Option<i64> = tx
            .query_row(
                "SELECT id FROM queued_messages WHERE thread_id = ? ORDER BY id LIMIT 1 OFFSET ?",
                params![thread_id, index as i64],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        let text: String = tx.query_row(
            "SELECT text FROM queued_messages WHERE id = ?",
            params![id],
            |row| row.get(0),
        )?;
        tx.execute("DELETE FROM queued_messages WHERE id = ?", params![id])?;
        tx.commit()?;
        Ok(Some(text))
    }

    /// Rewrites the caller's snapshot of the queue in one transaction,
    /// preserving the given order. `expected_len` is the number of rows the
    /// caller read; rows appended after that (a concurrent `baton_send`) are
    /// preserved and the new list is inserted after them.
    pub fn replace_queued_messages(
        &self,
        thread_id: &str,
        messages: &[String],
        expected_len: usize,
    ) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM queued_messages WHERE id IN (
                SELECT id FROM queued_messages WHERE thread_id = ? ORDER BY id LIMIT ?
             )",
            params![thread_id, expected_len as i64],
        )?;
        let created_at = now_iso();
        for text in messages {
            tx.execute(
                "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, ?, ?)",
                params![thread_id, text, created_at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_queued_messages(&self, thread_id: &str) -> Result<()> {
        let write = self.write()?;
        write.execute(
            "DELETE FROM queued_messages WHERE thread_id = ?",
            params![thread_id],
        )?;
        write.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        write.commit()?;
        Ok(())
    }

    /// Saves the in-progress `/queue edit` text for a thread. One draft exists
    /// per thread, and a later save replaces it.
    pub fn save_queue_edit_draft(&self, thread_id: &str, queue_id: i64, body: &str) -> Result<()> {
        self.write_execute(
            "INSERT INTO queue_edit_drafts (thread_id, queue_id, body, updated_at) VALUES (?, ?, ?, ?)
             ON CONFLICT(thread_id) DO UPDATE SET queue_id = excluded.queue_id, body = excluded.body, updated_at = excluded.updated_at",
            params![thread_id, queue_id, body, now_iso()],
        )?;
        Ok(())
    }

    pub fn load_queue_edit_draft(&self, thread_id: &str) -> Result<Option<QueueEditDraft>> {
        self.db
            .query_row(
                "SELECT queue_id, body FROM queue_edit_drafts WHERE thread_id = ?",
                params![thread_id],
                |row| {
                    Ok(QueueEditDraft {
                        queue_id: row.get(0)?,
                        body: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn clear_queue_edit_draft(&self, thread_id: &str) -> Result<()> {
        self.write_execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        Ok(())
    }

    /// Clearing a queue and its audit event commit together. A clear with no
    /// queued rows is still recorded as an attempted mutation.
    pub fn clear_queued_messages_with_audit(
        &self,
        thread_id: &str,
        event: &NewAuditEvent,
    ) -> Result<AuditEventRow> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "DELETE FROM queued_messages WHERE thread_id = ?",
            params![thread_id],
        )?;
        write.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        let id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(Self::audit_event_row(id, created_at, event))
    }

    /// Clears one thread's queue with its audit row and idempotency claim in
    /// one transaction. A replay reports the stored response and deletes
    /// nothing that was queued after the first call.
    pub fn clear_queued_messages_with_audit_idempotent(
        &self,
        thread_id: &str,
        key: &str,
        operation: &str,
        response: &str,
        event: &NewAuditEvent,
    ) -> Result<QueueClearOutcome> {
        let created_at = now_iso();
        let write = self.write()?;
        write.execute(
            "DELETE FROM idempotent_requests WHERE created_at < ?",
            params![idempotency_cutoff()],
        )?;
        let stored: Option<(String, String)> = write
            .query_row(
                "SELECT operation, response FROM idempotent_requests WHERE key = ?",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((stored_operation, stored_response)) = stored {
            write.commit()?;
            return if stored_operation == operation {
                Ok(QueueClearOutcome::Replayed(stored_response))
            } else {
                Ok(QueueClearOutcome::Conflict(format!(
                    "idempotency key was used for {stored_operation}, not {operation}"
                )))
            };
        }
        let count = write.execute(
            "DELETE FROM queued_messages WHERE thread_id = ?",
            params![thread_id],
        )?;
        write.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        let audit_id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.execute(
            "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?, ?, ?, ?, ?)",
            params![key, operation, thread_id, response, created_at],
        )?;
        write.commit()?;
        Ok(QueueClearOutcome::Cleared {
            count,
            event: Box::new(Self::audit_event_row(audit_id, created_at, event)),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_subagent(
        &self,
        thread_id: &str,
        turn: i64,
        provider: &str,
        call_id: Option<&str>,
        name: &str,
        detail: Option<&str>,
        effort: Option<&str>,
        status: &str,
        started_at: &str,
        finished_at: Option<&str>,
    ) -> Result<()> {
        self.write_execute(
            "INSERT INTO subagents (thread_id, turn, provider, call_id, name, detail, effort, status, started_at, finished_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![thread_id, turn, provider, call_id, name, detail, effort, status, started_at, finished_at],
        )?;
        Ok(())
    }

    /// Upserts one live subagent row. Rows are matched by thread, turn,
    /// call id (when present, else name), and start stamp, so a repeated
    /// start changes its row in place, a completion settles the same row,
    /// and a later start with the same call id gets a fresh row.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_subagent(
        &self,
        thread_id: &str,
        turn: i64,
        provider: &str,
        call_id: Option<&str>,
        name: &str,
        detail: Option<&str>,
        effort: Option<&str>,
        status: &str,
        started_at: &str,
        finished_at: Option<&str>,
    ) -> Result<()> {
        let write = self.write()?;
        let existing: Option<i64> = match call_id {
            Some(call_id) => write
                .query_row(
                    "SELECT id FROM subagents WHERE thread_id = ? AND turn = ? AND call_id = ? AND started_at = ? ORDER BY id DESC LIMIT 1",
                    params![thread_id, turn, call_id, started_at],
                    |row| row.get(0),
                )
                .optional()?,
            None => write
                .query_row(
                    "SELECT id FROM subagents WHERE thread_id = ? AND turn = ? AND call_id IS NULL AND name = ? AND started_at = ? ORDER BY id DESC LIMIT 1",
                    params![thread_id, turn, name, started_at],
                    |row| row.get(0),
                )
                .optional()?,
        };
        match existing {
            Some(id) => {
                write.execute(
                    "UPDATE subagents SET provider = ?, name = ?, detail = ?, effort = ?, status = ?, finished_at = ? WHERE id = ?",
                    params![provider, name, detail, effort, status, finished_at, id],
                )?;
            }
            None => {
                write.execute(
                    "INSERT INTO subagents (thread_id, turn, provider, call_id, name, detail, effort, status, started_at, finished_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![thread_id, turn, provider, call_id, name, detail, effort, status, started_at, finished_at],
                )?;
            }
        }
        write.commit()?;
        Ok(())
    }

    pub fn list_subagents(&self, thread_id: &str) -> Result<Vec<SubagentRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, turn, provider, call_id, name, detail, effort, status, started_at, finished_at FROM subagents WHERE thread_id = ? ORDER BY id",
        )?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                Ok(SubagentRow {
                    id: row.get(0)?,
                    thread_id: row.get(1)?,
                    turn: row.get(2)?,
                    provider: row.get(3)?,
                    call_id: row.get(4)?,
                    name: row.get(5)?,
                    detail: row.get(6)?,
                    effort: row.get(7)?,
                    status: row.get(8)?,
                    started_at: row.get(9)?,
                    finished_at: row.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every recorded subagent across threads, newest first, with the thread
    /// title so a cross-session view can name where each agent ran.
    pub fn list_all_subagents(&self, limit: usize) -> Result<Vec<(String, SubagentRow)>> {
        let mut statement = self.db.prepare(
            "SELECT t.title, s.id, s.thread_id, s.turn, s.provider, s.call_id, s.name, s.detail, s.effort, s.status, s.started_at, s.finished_at FROM subagents s JOIN threads t ON t.id = s.thread_id ORDER BY s.id DESC LIMIT ?",
        )?;
        let rows = statement
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    SubagentRow {
                        id: row.get(1)?,
                        thread_id: row.get(2)?,
                        turn: row.get(3)?,
                        provider: row.get(4)?,
                        call_id: row.get(5)?,
                        name: row.get(6)?,
                        detail: row.get(7)?,
                        effort: row.get(8)?,
                        status: row.get(9)?,
                        started_at: row.get(10)?,
                        finished_at: row.get(11)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn add_message(
        &self,
        thread_id: &str,
        turn: i64,
        role: &str,
        provider: Option<&str>,
        model: Option<&str>,
        text: &str,
    ) -> Result<i64> {
        // Insert and thread touch commit together: a retry after a failed
        // touch must not find the row already inserted and duplicate it.
        let write = self.write()?;
        write.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![thread_id, turn, role, provider, model, text, now_iso()],
        )?;
        let id = write.last_insert_rowid();
        Self::touch_thread_with(&write, thread_id)?;
        write.commit()?;
        Ok(id)
    }

    /// Records an answered card and its audit row in one transaction. The
    /// answer becomes a user row on the turn that asked, so `/find`, handoff,
    /// and the transcript count it like a typed reply.
    pub fn add_question_answer_with_audit(
        &self,
        thread_id: &str,
        text: &str,
        event: &NewAuditEvent,
    ) -> Result<AuditEventRow> {
        let created_at = now_iso();
        let tx = self.write()?;
        Self::insert_question_answer_message_on(&tx, thread_id, text)?;
        let id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(Self::audit_event_row(id, created_at, event))
    }

    /// Stores one terminal command and its captured result as two adjacent
    /// transcript rows. Both rows carry turn 0 so a later harness handoff does
    /// not treat local terminal output as conversation context.
    pub fn add_terminal_result(
        &self,
        thread_id: &str,
        command: &str,
        status: &str,
        output: &str,
    ) -> Result<(i64, i64)> {
        let write = self.write()?;
        let created_at = now_iso();
        write.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 0, 'shell', NULL, NULL, ?, ?)",
            params![thread_id, command, created_at],
        )?;
        let command_id = write.last_insert_rowid();
        write.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 0, 'shell-output', NULL, NULL, ?, ?)",
            params![thread_id, format!("{status}\n{output}"), created_at],
        )?;
        let output_id = write.last_insert_rowid();
        write.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            params![created_at, thread_id],
        )?;
        write.commit()?;
        Ok((command_id, output_id))
    }

    pub fn list_recent_messages(&self, thread_id: &str, limit: usize) -> Result<Vec<MessageRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, turn, role, provider, model, text, created_at
             FROM messages WHERE thread_id = ? ORDER BY id DESC LIMIT ?",
        )?;
        let mut rows = statement
            .query_map(params![thread_id, limit as i64], Self::map_message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// Total messages after a covered turn and how many of them are real
    /// conversation rows. A bare `/compact` and a `reasoning` row are excluded
    /// because the handoff never renders either; the reasoning stays private
    /// to the harness that produced it.
    pub fn handoff_message_counts(
        &self,
        thread_id: &str,
        covered_turn: i64,
    ) -> Result<(usize, usize)> {
        let (total, considered): (i64, i64) = self.db.query_row(
            "SELECT COALESCE(SUM(CASE WHEN role = 'reasoning' THEN 0 ELSE 1 END), 0),
                    COALESCE(SUM(CASE WHEN role = 'reasoning' THEN 0 WHEN role = 'user' AND TRIM(text, char(9) || char(10) || char(11) || char(12) || char(13) || ' ') = '/compact' THEN 0 ELSE 1 END), 0)
             FROM messages WHERE thread_id = ? AND turn > ?",
            params![thread_id, covered_turn],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((total.max(0) as usize, considered.max(0) as usize))
    }

    /// The newest user instruction after a covered turn that is not a bare
    /// `/compact`. The handoff keeps it even when the recent-message window
    /// starts after it.
    pub fn latest_handoff_instruction(
        &self,
        thread_id: &str,
        covered_turn: i64,
    ) -> Result<Option<MessageRow>> {
        Ok(self
            .db
            .query_row(
                "SELECT id, thread_id, turn, role, provider, model, text, created_at
                 FROM messages
                 WHERE thread_id = ? AND turn > ? AND role = 'user' AND TRIM(text, char(9) || char(10) || char(11) || char(12) || char(13) || ' ') <> '/compact'
                 ORDER BY id DESC LIMIT 1",
                params![thread_id, covered_turn],
                Self::map_message,
            )
            .optional()?)
    }

    /// Messages before an id, oldest first, capped at `limit`. A transcript
    /// page prepends this result and keeps its scroll anchored.
    pub fn list_messages_before(
        &self,
        thread_id: &str,
        before: i64,
        limit: usize,
    ) -> Result<Vec<MessageRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, turn, role, provider, model, text, created_at
             FROM messages WHERE thread_id = ? AND id < ? ORDER BY id DESC LIMIT ?",
        )?;
        let mut rows = statement
            .query_map(params![thread_id, before, limit as i64], Self::map_message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// Messages newer than a covered turn, walking backward from an id
    /// cursor and returning the page oldest first. The handoff budget pages
    /// through this without loading messages the provider already saw.
    pub fn list_messages_since_turn_before(
        &self,
        thread_id: &str,
        after_turn: i64,
        before: i64,
        limit: usize,
    ) -> Result<Vec<MessageRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, turn, role, provider, model, text, created_at
             FROM messages WHERE thread_id = ? AND turn > ? AND id < ?
             ORDER BY id DESC LIMIT ?",
        )?;
        let mut rows = statement
            .query_map(
                params![thread_id, after_turn, before, limit as i64],
                Self::map_message,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// Messages after an id, oldest first. `messages.id` is AUTOINCREMENT, so
    /// a client can resume from the cursor without missing or repeating rows.
    pub fn list_messages_after(
        &self,
        thread_id: &str,
        after: i64,
        limit: usize,
    ) -> Result<Vec<MessageRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, thread_id, turn, role, provider, model, text, created_at
             FROM messages WHERE thread_id = ? AND id > ? ORDER BY id ASC LIMIT ?",
        )?;
        let rows = statement
            .query_map(params![thread_id, after, limit as i64], Self::map_message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn map_message(row: &rusqlite::Row) -> rusqlite::Result<MessageRow> {
        Ok(MessageRow {
            id: row.get(0)?,
            thread_id: row.get(1)?,
            turn: row.get(2)?,
            role: row.get(3)?,
            provider: row.get(4)?,
            model: row.get(5)?,
            text: row.get(6)?,
            created_at: row.get(7)?,
        })
    }

    pub fn list_messages(&self, thread_id: &str) -> Result<Vec<MessageRow>> {
        let mut statement = self
            .db
            .prepare("SELECT id, thread_id, turn, role, provider, model, text, created_at FROM messages WHERE thread_id = ? ORDER BY id")?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                Ok(MessageRow {
                    id: row.get(0)?,
                    thread_id: row.get(1)?,
                    turn: row.get(2)?,
                    role: row.get(3)?,
                    provider: row.get(4)?,
                    model: row.get(5)?,
                    text: row.get(6)?,
                    created_at: row.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Substring search across folded conversation text and thread titles. A
    /// cwd limits results to one project; None searches every durable thread.
    pub fn search_messages(
        &self,
        cwd: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MessageSearchRow>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let folded_query = crate::search::fold_search_text(query);
        if folded_query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 500) as i64;
        let mut statement = self.db.prepare(
            "WITH filtered_threads AS MATERIALIZED (
               SELECT id, title, updated_at, created_at,
                      CASE WHEN ?4 = 1 AND length(CAST(title AS BLOB)) = length(title)
                           THEN instr(lower(title), ?1) > 0
                           ELSE baton_search_contains(title, ?1) > 0
                      END AS title_hit
               FROM threads
               WHERE ?2 IS NULL OR cwd = ?2
             )
             SELECT message_id, thread_id, title, turn, role, provider, model, text, created_at, title_hit
             FROM (
               SELECT m.id AS message_id, m.thread_id AS thread_id, t.title AS title, m.turn AS turn,
                      m.role AS role, m.provider AS provider, m.model AS model, m.text AS text,
                      m.created_at AS created_at, t.title_hit AS title_hit,
                      CASE WHEN t.title_hit = 1 THEN 1
                           WHEN ?4 = 1 AND length(CAST(m.text AS BLOB)) = length(m.text)
                           THEN instr(lower(m.text), ?1) > 0
                           ELSE baton_search_contains(m.text, ?1) > 0
                      END AS text_hit,
                      t.updated_at AS thread_updated_at
               FROM messages m JOIN filtered_threads t ON t.id = m.thread_id
               UNION ALL
               SELECT 0, t.id, t.title, 0, 'thread', NULL, NULL, '', t.created_at,
                      t.title_hit, 0, t.updated_at
               FROM filtered_threads t
               WHERE t.title_hit = 1
                 AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.thread_id = t.id)
             )
             WHERE title_hit = 1 OR text_hit = 1
             ORDER BY title_hit DESC,
                      CASE WHEN title_hit = 1 THEN thread_updated_at END DESC,
                      message_id DESC
             LIMIT ?3",
        )?;
        let map = |row: &rusqlite::Row| {
            Ok(MessageSearchRow {
                message_id: row.get(0)?,
                thread_id: row.get(1)?,
                title: row.get(2)?,
                turn: row.get(3)?,
                role: row.get(4)?,
                provider: row.get(5)?,
                model: row.get(6)?,
                text: row.get(7)?,
                created_at: row.get(8)?,
            })
        };
        let rows = statement
            .query_map(
                params![folded_query, cwd, limit, folded_query.is_ascii()],
                map,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn add_checkpoint(&self, thread_id: &str, turn: i64, git_ref: &str) -> Result<()> {
        self.write_execute(
            "INSERT INTO checkpoints (thread_id, turn, git_ref, created_at) VALUES (?, ?, ?, ?) ON CONFLICT (thread_id, turn) DO UPDATE SET git_ref = excluded.git_ref",
            params![thread_id, turn, git_ref, now_iso()],
        )?;
        Ok(())
    }

    pub fn list_checkpoints(&self, thread_id: &str) -> Result<Vec<CheckpointRow>> {
        let mut statement = self.db.prepare(
            "SELECT thread_id, turn, git_ref, created_at FROM checkpoints WHERE thread_id = ? ORDER BY turn",
        )?;
        let rows = statement
            .query_map(params![thread_id], |row| {
                Ok(CheckpointRow {
                    thread_id: row.get(0)?,
                    turn: row.get(1)?,
                    git_ref: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_checkpoint(&self, thread_id: &str, turn: i64) -> Result<Option<CheckpointRow>> {
        self.db
            .query_row(
                "SELECT thread_id, turn, git_ref, created_at FROM checkpoints WHERE thread_id = ? AND turn = ?",
                params![thread_id, turn],
                |row| {
                    Ok(CheckpointRow {
                        thread_id: row.get(0)?,
                        turn: row.get(1)?,
                        git_ref: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn add_usage(
        &self,
        thread_id: &str,
        turn: i64,
        provider: impl Into<crate::types::ProviderKey>,
        model: Option<&str>,
        usage: &TurnUsage,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        self.write_execute(
            "INSERT INTO usage (thread_id, turn, provider, model, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, cost_usd, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                thread_id,
                turn,
                provider.as_str(),
                model,
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens,
                usage.cache_creation_tokens,
                usage.cost_usd,
                now_iso()
            ],
        )?;
        Ok(())
    }

    pub fn add_usage_with_source(
        &self,
        thread_id: &str,
        turn: i64,
        provider: impl Into<crate::types::ProviderKey>,
        model: Option<&str>,
        usage: &TurnUsage,
        cost_source: crate::usage_pricing::CostSource,
    ) -> Result<()> {
        let provider: crate::types::ProviderKey = provider.into();
        self.write_execute(
            "INSERT INTO usage (thread_id, turn, provider, model, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, cost_usd, cost_source, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                thread_id,
                turn,
                provider.as_str(),
                model,
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens,
                usage.cache_creation_tokens,
                usage.cost_usd,
                cost_source.as_str(),
                now_iso()
            ],
        )?;
        Ok(())
    }

    pub fn list_usage(&self, thread_id: Option<&str>) -> Result<Vec<UsageRow>> {
        let (sql, binds): (String, Vec<String>) = match thread_id {
            Some(thread_id) => (
                "SELECT id, thread_id, turn, provider, model, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, cost_usd, cost_source, created_at FROM usage WHERE thread_id = ? ORDER BY id".to_string(),
                vec![thread_id.to_string()],
            ),
            None => (
                "SELECT id, thread_id, turn, provider, model, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, cost_usd, cost_source, created_at FROM usage ORDER BY id".to_string(),
                Vec::new(),
            ),
        };
        let mut statement = self.db.prepare(&sql)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(binds), |row| {
                let provider: String = row.get(3)?;
                Ok(UsageRow {
                    thread_id: row.get(1)?,
                    turn: row.get(2)?,
                    provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Claude),
                    model: row.get(4)?,
                    usage: TurnUsage {
                        input_tokens: row.get(5)?,
                        output_tokens: row.get(6)?,
                        cache_read_tokens: row.get(7)?,
                        cache_creation_tokens: row.get(8)?,
                        cost_usd: row.get(9)?,
                    },
                    cost_source: row
                        .get::<_, Option<String>>(10)?
                        .as_deref()
                        .and_then(crate::usage_pricing::CostSource::parse),
                    created_at: row.get(11)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn set_native_rewind_pending(
        &self,
        thread_id: &str,
        provider: ProviderId,
        turn: i64,
    ) -> Result<()> {
        self.write_execute(
            "INSERT INTO native_rewinds (thread_id, provider, turn, created_at) VALUES (?, ?, ?, ?) ON CONFLICT(thread_id) DO UPDATE SET provider = excluded.provider, turn = excluded.turn, created_at = excluded.created_at",
            params![thread_id, provider.as_str(), turn, now_iso()],
        )?;
        Ok(())
    }

    pub fn native_rewind_pending(&self, thread_id: &str) -> Result<Option<NativeRewindPending>> {
        let row = self
            .db
            .query_row(
                "SELECT thread_id, provider, turn, created_at FROM native_rewinds WHERE thread_id = ?",
                params![thread_id],
                |row| {
                    let provider: String = row.get(1)?;
                    Ok(NativeRewindPending {
                        thread_id: row.get(0)?,
                        provider: ProviderId::parse(&provider).unwrap_or(ProviderId::Codex),
                        turn: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn clear_native_rewind_pending(&self, thread_id: &str) -> Result<()> {
        self.write_execute(
            "DELETE FROM native_rewinds WHERE thread_id = ?",
            params![thread_id],
        )?;
        Ok(())
    }

    pub fn rewind_thread(&self, thread_id: &str, from_turn: i64) -> Result<()> {
        self.rewind_thread_inner(thread_id, from_turn, false)
    }

    /// Rewinds Baton's copy but keeps the native provider session. Use this
    /// after a provider-native rollback has already truncated provider history.
    pub fn rewind_thread_keeping_provider_sessions(
        &self,
        thread_id: &str,
        from_turn: i64,
    ) -> Result<()> {
        self.rewind_thread_inner(thread_id, from_turn, true)
    }

    /// The main database file size and the bytes SQLite can reuse without
    /// growing it. Step retention runs only when the difference reaches 1 GiB.
    pub fn database_pages(&self) -> Result<(u64, u64)> {
        let page_size: i64 = self
            .db
            .query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let page_count: i64 = self
            .db
            .query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let freelist: i64 = self
            .db
            .query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
        let page_size = page_size.max(0) as u64;
        Ok((
            page_count.max(0) as u64 * page_size,
            freelist.max(0) as u64 * page_size,
        ))
    }

    /// Deletes up to `limit` old tool and reasoning rows. A thread is eligible
    /// when nothing touched it since `thread_cutoff`, or since
    /// `delegated_cutoff` when an orchestration task owns the thread. Messages,
    /// answers, diffs, shell rows, failed tool calls, side chats, and threads
    /// with an active turn or queued task stay.
    pub fn prune_old_steps(
        &self,
        thread_cutoff: &str,
        delegated_cutoff: &str,
        limit: usize,
    ) -> Result<usize> {
        let write = self.write()?;
        let removed = write.execute(
            "DELETE FROM messages
              WHERE id IN (
                SELECT m.id
                  FROM messages m
                  JOIN threads t ON t.id = m.thread_id
                 WHERE m.role IN ('tool', 'reasoning')
                   AND NOT (m.role = 'tool' AND substr(m.text, 1, 1) = ?1)
                   AND t.updated_at <= CASE
                         WHEN EXISTS (
                           SELECT 1 FROM orchestration_tasks ot WHERE ot.thread_id = t.id
                         ) THEN ?3
                         ELSE ?2
                       END
                   AND NOT EXISTS (SELECT 1 FROM side_chats sc WHERE sc.thread_id = t.id)
                   AND NOT EXISTS (
                     SELECT 1 FROM turns tu
                      WHERE tu.thread_id = t.id
                        AND tu.phase IN ('queued', 'running', 'settling')
                   )
                   AND NOT EXISTS (
                     SELECT 1 FROM orchestration_tasks ot
                      WHERE ot.thread_id = t.id AND ot.status IN ('queued', 'running')
                   )
                 ORDER BY m.id
                 LIMIT ?4
              )",
            params![
                FAILED_TOOL_MARKER,
                thread_cutoff,
                delegated_cutoff,
                limit as i64
            ],
        )?;
        write.commit()?;
        Ok(removed)
    }

    /// Returns free pages to the file system when the store uses incremental
    /// auto-vacuum. Step retention calls this after a pass that deleted rows.
    pub fn reclaim_free_pages(&self) -> Result<()> {
        self.incremental_vacuum()
    }

    /// Replaces the transcript with a summary pair for `/compact`. Unlike a
    /// rewind, the tokens were already spent, so usage rows stay for `/usage`
    /// and the spend history. Turn records, queued work, review notes, subagent
    /// rows, and the native session belong to the replaced transcript and are
    /// cleared. `next_turn_number` reads messages, so the summary keeps the
    /// turn sequence monotonic and later turns cannot collide with old usage.
    pub fn compact_thread(&self, thread_id: &str, summary: &str) -> Result<i64> {
        let next_turn = self.next_turn_number(thread_id)?;
        let now = now_iso();
        let tx = self.write()?;
        tx.execute(
            "DELETE FROM messages WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute("DELETE FROM turns WHERE thread_id = ?", params![thread_id])?;
        tx.execute(
            "DELETE FROM queued_messages WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM review_notes WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM review_viewed WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM subagents WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM provider_sessions WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM native_rewinds WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, 'user', NULL, NULL, 'compact', ?)",
            params![thread_id, next_turn, now],
        )?;
        tx.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, 'assistant', NULL, NULL, ?, ?)",
            params![thread_id, next_turn, summary, now],
        )?;
        tx.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            params![now, thread_id],
        )?;
        tx.commit()?;
        let _ = self.incremental_vacuum();
        Ok(next_turn)
    }

    fn rewind_thread_inner(
        &self,
        thread_id: &str,
        from_turn: i64,
        keep_provider_sessions: bool,
    ) -> Result<()> {
        if let Some(pending) = self.native_rewind_pending(thread_id)? {
            if pending.turn != from_turn {
                anyhow::bail!(
                    "thread has a pending {} native rewind to turn {}; run `baton rewind -t {} --turn {}` without --native to finish it first",
                    pending.provider,
                    pending.turn,
                    &thread_id[..8.min(thread_id.len())],
                    pending.turn
                );
            }
        }
        let tx = self.write()?;
        tx.execute(
            "DELETE FROM messages WHERE thread_id = ? AND turn >= ?",
            params![thread_id, from_turn],
        )?;
        tx.execute(
            "DELETE FROM usage WHERE thread_id = ? AND turn >= ?",
            params![thread_id, from_turn],
        )?;
        tx.execute(
            "DELETE FROM turns WHERE thread_id = ? AND turn >= ?",
            params![thread_id, from_turn],
        )?;
        tx.execute(
            "DELETE FROM queued_messages WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM queue_edit_drafts WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.execute(
            "DELETE FROM review_notes WHERE thread_id = ? AND turn >= ?",
            params![thread_id, from_turn],
        )?;
        tx.execute(
            "DELETE FROM review_viewed WHERE thread_id = ? AND turn >= ?",
            params![thread_id, from_turn],
        )?;
        if !keep_provider_sessions {
            tx.execute(
                "DELETE FROM provider_sessions WHERE thread_id = ?",
                params![thread_id],
            )?;
        }
        tx.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            params![now_iso(), thread_id],
        )?;
        tx.execute(
            "DELETE FROM native_rewinds WHERE thread_id = ?",
            params![thread_id],
        )?;
        tx.commit()?;
        let _ = self.incremental_vacuum();
        Ok(())
    }

    pub fn create_orchestration_run(&self, run: &NewOrchestrationRun<'_>) -> Result<()> {
        self.create_orchestration_run_owned(run, None, None)
    }

    pub fn create_orchestration_run_owned(
        &self,
        run: &NewOrchestrationRun<'_>,
        owner_pid: Option<u32>,
        owner_start: Option<&str>,
    ) -> Result<()> {
        let tx = self.write()?;
        Self::insert_orchestration_run(&tx, run, owner_pid, owner_start)?;
        tx.commit()?;
        Ok(())
    }

    /// Creates a run and its audit event in one transaction, so a run cannot
    /// exist without the row that names it.
    pub fn create_orchestration_run_owned_with_audit(
        &self,
        run: &NewOrchestrationRun<'_>,
        owner_pid: Option<u32>,
        owner_start: Option<&str>,
        event: &NewAuditEvent,
    ) -> Result<AuditEventRow> {
        let created_at = now_iso();
        let tx = self.write()?;
        Self::insert_orchestration_run(&tx, run, owner_pid, owner_start)?;
        let event_id = Self::insert_audit_event_in(&tx, event, &created_at)?;
        tx.commit()?;
        Ok(Self::audit_event_row(event_id, created_at, event))
    }

    fn insert_orchestration_run(
        tx: &Connection,
        run: &NewOrchestrationRun<'_>,
        owner_pid: Option<u32>,
        owner_start: Option<&str>,
    ) -> Result<()> {
        let NewOrchestrationRun {
            id,
            goal,
            coordinator_provider,
            coordinator_model,
            summary,
            plan_json,
            dirty_source,
        } = *run;
        tx.execute(
            "INSERT INTO orchestration_runs (id, goal, coordinator_provider, coordinator_model, summary, plan_json, status, dirty_source, created_at, owner_pid, owner_start) VALUES (?, ?, ?, ?, ?, ?, 'running', ?, ?, ?, ?)",
            params![
                id,
                goal,
                coordinator_provider.as_str(),
                coordinator_model,
                summary,
                plan_json,
                dirty_source as i64,
                now_iso(),
                owner_pid,
                owner_start,
            ],
        )?;
        Ok(())
    }

    /// Stores the orchestrator's user-facing answer without changing the run
    /// status. A settled run keeps its verdict if this write fails or the
    /// coordinator turn never runs.
    pub fn set_orchestration_run_summary(&self, id: &str, summary: &str) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_runs SET summary = ? WHERE id = ?",
            params![summary, id],
        )?;
        Ok(())
    }

    pub fn finish_orchestration_run(&self, id: &str, status: &str) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_runs SET status = ?, finished_at = ? WHERE id = ?",
            params![status, now_iso(), id],
        )?;
        Ok(())
    }

    /// Normal completion updates the run verdict and records the settle audit in
    /// one transaction. The operator settlement path closes open tasks and turns
    /// and keeps its own live-owner guard; this path is for the run owner after
    /// every task and turn is already terminal.
    pub fn finish_orchestration_run_with_audit(
        &self,
        id: &str,
        verdict: RunVerdict,
        event: &NewAuditEvent,
    ) -> Result<AuditEventRow> {
        let now = now_iso();
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE orchestration_runs SET status = ?, finished_at = ? WHERE id = ? AND status = 'running'",
            params![verdict.as_str(), now, id],
        )?;
        if changed == 0 {
            let settled: i64 = tx.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE action = 'orchestration.settle' AND target = ?",
                params![id],
                |row| row.get(0),
            )?;
            if settled > 0 {
                anyhow::bail!("orchestration run is already settled: {id}");
            }
            let changed = tx.execute(
                "UPDATE orchestration_runs SET status = ?, finished_at = ? WHERE id = ?",
                params![verdict.as_str(), now, id],
            )?;
            if changed != 1 {
                anyhow::bail!("orchestration run is not running: {id}");
            }
        }
        if matches!(verdict, RunVerdict::Completed) {
            Self::ensure_run_can_complete(&tx, id)?;
        }
        let event_id = Self::insert_audit_event_in(&tx, event, &now)?;
        tx.commit()?;
        Ok(Self::audit_event_row(event_id, now, event))
    }

    fn ensure_run_can_complete(tx: &Connection, run_id: &str) -> Result<()> {
        let short = &run_id[..8.min(run_id.len())];
        let (total_tasks, completed_tasks, open_tasks, open_turns): (i64, i64, i64, i64) = tx
            .query_row(
                "SELECT
                   (SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ?1),
                   (SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ?1 AND status = 'completed'),
                   (SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ?1 AND status IN ('queued', 'running')),
                   (SELECT COUNT(*) FROM turns WHERE thread_id IN (SELECT thread_id FROM orchestration_tasks WHERE run_id = ?1 AND thread_id IS NOT NULL) AND phase IN ('queued', 'running', 'settling'))",
                params![run_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        if total_tasks == 0 {
            let plan_json: String = tx.query_row(
                "SELECT plan_json FROM orchestration_runs WHERE id = ?",
                params![run_id],
                |row| row.get(0),
            )?;
            let has_reply = serde_json::from_str::<crate::orchestrate::Plan>(&plan_json)
                .ok()
                .and_then(|plan| plan.reply)
                .is_some_and(|reply| !reply.trim().is_empty());
            if has_reply {
                return Ok(());
            }
            anyhow::bail!("cannot settle run {short} as completed because it has no tasks");
        }
        if open_tasks > 0 {
            anyhow::bail!("cannot settle run {short} as completed with {open_tasks} open task(s)");
        }
        if completed_tasks != total_tasks {
            anyhow::bail!(
                "cannot settle run {short} as completed: {completed_tasks} of {total_tasks} task(s) completed"
            );
        }
        if open_turns > 0 {
            anyhow::bail!("cannot settle run {short} as completed with {open_turns} open turn(s)");
        }
        Ok(())
    }

    /// Converts a run whose orchestrator process is gone into a terminal
    /// verdict while preserving every worker that already completed.
    pub fn abandon_orchestration_run(&self, run_id: &str, error: &str) -> Result<()> {
        let now = now_iso();
        let tx = self.write()?;
        tx.execute(
            "UPDATE orchestration_tasks SET status = 'failed', error = COALESCE(NULLIF(error, ''), ?), finished_at = COALESCE(finished_at, ?) WHERE run_id = ? AND status IN ('queued', 'running')",
            params![error, now, run_id],
        )?;
        tx.execute(
            "UPDATE turns SET phase = 'unverified', error = COALESCE(error, ?), ended_at = COALESCE(ended_at, ?) WHERE thread_id IN (SELECT thread_id FROM orchestration_tasks WHERE run_id = ? AND thread_id IS NOT NULL) AND phase IN ('queued', 'running', 'settling')",
            params![error, now, run_id],
        )?;
        let total: i64 = tx.query_row(
            "SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ?",
            params![run_id],
            |row| row.get(0),
        )?;
        let completed: i64 = tx.query_row(
            "SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ? AND status = 'completed'",
            params![run_id],
            |row| row.get(0),
        )?;
        let cancelled: i64 = tx.query_row(
            "SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ? AND status = 'cancelled'",
            params![run_id],
            |row| row.get(0),
        )?;
        let needs_input: i64 = tx.query_row(
            "SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ? AND status = 'needs_input'",
            params![run_id],
            |row| row.get(0),
        )?;
        let blocked_reviews: i64 = tx.query_row(
            "SELECT COUNT(*) FROM orchestration_tasks WHERE run_id = ? AND review_status IN ('pending', 'request_changes', 'failed')",
            params![run_id],
            |row| row.get(0),
        )?;
        let status = if cancelled > 0 {
            "cancelled"
        } else if needs_input > 0 {
            "needs_input"
        } else if blocked_reviews > 0 {
            "needs_review"
        } else if total > 0 && completed == total {
            "completed"
        } else if completed > 0 {
            "partial"
        } else {
            "failed"
        };
        tx.execute(
            "UPDATE orchestration_runs SET status = ?, finished_at = ? WHERE id = ? AND status = 'running'",
            params![status, now, run_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Terminalizes one running orchestration from the operator surface. A
    /// completed verdict is accepted only when every task completed and no
    /// turn is still open.
    pub fn settle_orchestration_run(
        &self,
        run_id: &str,
        verdict: RunVerdict,
        force: bool,
    ) -> Result<RunSettlement> {
        self.settle_orchestration_run_inner(run_id, verdict, force, None)
    }

    /// Settles a run and appends its audit event in the same transaction, so a
    /// refused settlement writes no event and a rejected event rolls back.
    pub fn settle_orchestration_run_with_audit(
        &self,
        run_id: &str,
        verdict: RunVerdict,
        force: bool,
        event: &NewAuditEvent,
    ) -> Result<RunSettlement> {
        self.settle_orchestration_run_inner(run_id, verdict, force, Some(event))
    }

    fn settle_orchestration_run_inner(
        &self,
        run_id: &str,
        verdict: RunVerdict,
        force: bool,
        event: Option<&NewAuditEvent>,
    ) -> Result<RunSettlement> {
        let short = &run_id[..8.min(run_id.len())];
        let now = now_iso();
        let tx = self.write()?;
        let (current, owner_pid, owner_start): (String, Option<u32>, Option<String>) = tx
            .query_row(
                "SELECT status, owner_pid, owner_start FROM orchestration_runs WHERE id = ?",
                params![run_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("no orchestration run matches {run_id}"))?;
        if current != "running" {
            anyhow::bail!("run {short} is already {current}");
        }
        if !force {
            if let Some(pid) = owner_pid {
                if crate::process::process_identity_alive(pid, owner_start.as_deref()) {
                    anyhow::bail!(
                        "run {short} is still owned by live process {pid}; stop it or pass --force"
                    );
                }
            }
        }
        let task_status = match verdict {
            RunVerdict::Completed => {
                Self::ensure_run_can_complete(&tx, run_id)?;
                None
            }
            RunVerdict::Cancelled => Some("cancelled"),
            RunVerdict::Partial
            | RunVerdict::Failed
            | RunVerdict::NeedsReview
            | RunVerdict::NeedsInput => Some("failed"),
        };
        let error = format!("settled by operator as {}", verdict.as_str());
        let tasks = match task_status {
            Some(task_status) => tx.execute(
                "UPDATE orchestration_tasks SET status = ?, error = COALESCE(NULLIF(error, ''), ?), finished_at = COALESCE(finished_at, ?) WHERE run_id = ? AND status IN ('queued', 'running')",
                params![task_status, error, now, run_id],
            )?,
            None => 0,
        };
        let turns = if task_status.is_some() {
            tx.execute(
                "UPDATE turns SET phase = 'unverified', error = COALESCE(error, ?), ended_at = COALESCE(ended_at, ?) WHERE thread_id IN (SELECT thread_id FROM orchestration_tasks WHERE run_id = ? AND thread_id IS NOT NULL) AND phase IN ('queued', 'running', 'settling')",
                params![error, now, run_id],
            )?
        } else {
            0
        };
        let closed = tx.execute(
            "UPDATE orchestration_runs SET status = ?, finished_at = ? WHERE id = ? AND status = 'running'",
            params![verdict.as_str(), now, run_id],
        )?;
        if closed != 1 {
            anyhow::bail!("run {short} changed while it was being settled; retry");
        }
        if let Some(event) = event {
            Self::insert_audit_event_in(&tx, event, &now)?;
        }
        tx.commit()?;
        Ok(RunSettlement { tasks, turns })
    }

    /// D-5 shutdown for work this host owns. A deliberate host stop records
    /// its turns as unverified with the host reason, cancels open tasks, and
    /// lets the run verdict derive to cancelled. Work owned by another
    /// process is untouched.
    pub fn cancel_host_work(
        &self,
        owner_pid: u32,
        owner_start: Option<&str>,
        reason: &str,
    ) -> Result<HostWorkSettlement> {
        let now = now_iso();
        let turns = self.write_execute(
            "UPDATE turns SET phase = 'unverified', error = COALESCE(error, ?), ended_at = COALESCE(ended_at, ?) WHERE phase IN ('queued', 'running', 'settling') AND owner_pid = ? AND owner_start IS ?",
            params![reason, now, owner_pid, owner_start],
        )?;
        let runs = {
            let mut statement = self.db.prepare(
                "SELECT id FROM orchestration_runs WHERE status = 'running' AND owner_pid = ? AND owner_start IS ? ORDER BY created_at",
            )?;
            let rows = statement
                .query_map(params![owner_pid, owner_start], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let mut tasks = 0;
        if !runs.is_empty() {
            let tx = self.write()?;
            for run_id in &runs {
                tasks += tx.execute(
                    "UPDATE orchestration_tasks SET status = 'cancelled', error = COALESCE(NULLIF(error, ''), ?), finished_at = COALESCE(finished_at, ?) WHERE run_id = ? AND status IN ('queued', 'running')",
                    params![reason, now, run_id],
                )?;
            }
            tx.commit()?;
            for run_id in &runs {
                self.abandon_orchestration_run(run_id, reason)?;
            }
        }
        Ok(HostWorkSettlement { turns, tasks, runs })
    }

    pub fn archive_orchestration_run(&self, id: &str) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_runs SET archived_at = COALESCE(archived_at, ?) WHERE id = ?",
            params![now_iso(), id],
        )?;
        Ok(())
    }

    pub fn add_orchestration_task(&self, task: &NewOrchestrationTask<'_>) -> Result<()> {
        let NewOrchestrationTask {
            id,
            run_id,
            position,
            title,
            provider,
            model,
            prompt,
            worktree_path,
            branch,
            commit_sha,
            thread_id,
            status,
            text,
            error,
            created_at,
            finished_at,
            snapshot_base,
            snapshot_tree,
            reasoning_effort,
        } = *task;
        self.write_execute(
            "INSERT INTO orchestration_tasks (id, run_id, position, title, provider, model, prompt, worktree_path, branch, commit_sha, thread_id, status, text, error, created_at, finished_at, snapshot_base, snapshot_tree, reasoning_effort) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                id,
                run_id,
                position,
                title,
                provider.as_str(),
                model,
                prompt,
                worktree_path,
                branch,
                commit_sha,
                thread_id,
                status,
                text,
                error,
                created_at,
                finished_at,
                snapshot_base,
                snapshot_tree,
                reasoning_effort,
            ],
        )?;
        Ok(())
    }

    pub fn mark_orchestration_task_merged(&self, id: &str, merged_at: &str) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_tasks SET merged_at = ? WHERE id = ?",
            params![merged_at, id],
        )?;
        Ok(())
    }

    pub fn mark_orchestration_task_pr(&self, id: &str, pr_url: &str) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_tasks SET pr_url = ? WHERE id = ?",
            params![pr_url, id],
        )?;
        Ok(())
    }

    pub fn list_orchestration_runs(&self, limit: usize) -> Result<Vec<OrchestrationRunRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, goal, coordinator_provider, coordinator_model, summary, plan_json, status, dirty_source, created_at, finished_at, archived_at, owner_pid, owner_start FROM orchestration_runs ORDER BY created_at DESC LIMIT ?",
        )?;
        let rows = statement
            .query_map(params![limit as i64], map_orchestration_run)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn find_orchestration_runs(&self, run_id: &str) -> Result<Vec<OrchestrationRunRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, goal, coordinator_provider, coordinator_model, summary, plan_json, status, dirty_source, created_at, finished_at, archived_at, owner_pid, owner_start FROM orchestration_runs WHERE id = ? OR id LIKE ? ORDER BY created_at DESC LIMIT 3",
        )?;
        let pattern = format!("{run_id}%");
        let rows = statement
            .query_map(params![run_id, pattern], map_orchestration_run)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The newest running orchestration that has a task on this thread. A
    /// thread can carry tasks from older settled runs, so a single latest
    /// task is not enough to name the run blocking a retry.
    pub fn running_orchestration_for_thread(
        &self,
        thread_id: &str,
    ) -> Result<Option<OrchestrationRunRow>> {
        let mut statement = self.db.prepare(
            "SELECT r.id, r.goal, r.coordinator_provider, r.coordinator_model, r.summary, r.plan_json, r.status, r.dirty_source, r.created_at, r.finished_at, r.archived_at, r.owner_pid, r.owner_start FROM orchestration_runs r JOIN orchestration_tasks t ON t.run_id = r.id WHERE t.thread_id = ? AND r.status = 'running' ORDER BY r.created_at DESC, r.id DESC LIMIT 1",
        )?;
        Ok(statement
            .query_row(params![thread_id], map_orchestration_run)
            .optional()?)
    }

    pub fn list_running_orchestration_runs(&self) -> Result<Vec<OrchestrationRunRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, goal, coordinator_provider, coordinator_model, summary, plan_json, status, dirty_source, created_at, finished_at, archived_at, owner_pid, owner_start FROM orchestration_runs WHERE status = 'running' ORDER BY created_at",
        )?;
        let rows = statement
            .query_map([], map_orchestration_run)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn shipped_worktree_branches(&self) -> Result<Vec<String>> {
        let mut statement = self.db.prepare(
            "SELECT DISTINCT branch FROM orchestration_tasks WHERE pr_url IS NOT NULL AND branch IS NOT NULL",
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn list_orchestration_tasks(&self, run_id: &str) -> Result<Vec<OrchestrationTaskRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, run_id, position, title, provider, model, prompt, worktree_path, branch, commit_sha, thread_id, status, text, error, review_status, review_text, reviewed_at, created_at, finished_at, merged_at, pr_url, snapshot_base, snapshot_tree, reasoning_effort, keep_open FROM orchestration_tasks WHERE run_id = ? ORDER BY position, created_at, id",
        )?;
        let rows = statement
            .query_map(params![run_id], map_orchestration_task)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_orchestration_task(&self, task_id: &str) -> Result<Option<OrchestrationTaskRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, run_id, position, title, provider, model, prompt, worktree_path, branch, commit_sha, thread_id, status, text, error, review_status, review_text, reviewed_at, created_at, finished_at, merged_at, pr_url, snapshot_base, snapshot_tree, reasoning_effort, keep_open FROM orchestration_tasks WHERE id = ?",
        )?;
        let row = statement
            .query_row(params![task_id], map_orchestration_task)
            .optional()?;
        Ok(row)
    }

    pub fn orchestration_task_for_thread(
        &self,
        thread_id: &str,
    ) -> Result<Option<OrchestrationTaskRow>> {
        let mut statement = self.db.prepare(
            "SELECT id, run_id, position, title, provider, model, prompt, worktree_path, branch, commit_sha, thread_id, status, text, error, review_status, review_text, reviewed_at, created_at, finished_at, merged_at, pr_url, snapshot_base, snapshot_tree, reasoning_effort, keep_open FROM orchestration_tasks WHERE thread_id = ? ORDER BY created_at DESC LIMIT 1",
        )?;
        let row = statement
            .query_row(params![thread_id], map_orchestration_task)
            .optional()?;
        Ok(row)
    }

    /// Persists `keep_open = 1` on one orchestration worker task and writes its
    /// audit row in the same transaction. Returns `None` when no task matches,
    /// `Some((false, None))` when already kept open, or `Some((true, Some(event)))`
    /// on the transition.
    pub fn keep_orchestration_task_open_with_audit(
        &self,
        task_id: &str,
        event: &NewAuditEvent,
    ) -> Result<Option<(bool, Option<Box<AuditEventRow>>)>> {
        let created_at = now_iso();
        let write = self.write()?;
        let existing: Option<i64> = write
            .query_row(
                "SELECT keep_open FROM orchestration_tasks WHERE id = ?",
                params![task_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = existing else {
            write.commit()?;
            return Ok(None);
        };
        if current != 0 {
            write.commit()?;
            return Ok(Some((false, None)));
        }
        write.execute(
            "UPDATE orchestration_tasks SET keep_open = 1 WHERE id = ?",
            params![task_id],
        )?;
        let audit_id = Self::insert_audit_event_in(&write, event, &created_at)?;
        write.commit()?;
        Ok(Some((
            true,
            Some(Box::new(Self::audit_event_row(audit_id, created_at, event))),
        )))
    }

    /// Every running worker that is waiting for an answer, newest run first.
    /// Tasks without a thread cannot be answered from the TUI, so they are not
    /// offered; the run report still names them.
    pub fn list_worker_questions(&self) -> Result<Vec<WorkerQuestionRow>> {
        let mut statement = self.db.prepare(
            "SELECT task.id, task.run_id, task.thread_id, task.title, task.text, task.created_at
             FROM orchestration_tasks task
             JOIN orchestration_runs run ON run.id = task.run_id
             WHERE task.status = 'needs_input'
               AND task.thread_id IS NOT NULL
               AND run.archived_at IS NULL
             ORDER BY task.created_at DESC, task.position",
        )?;
        let rows = statement.query_map([], |row| {
            let text: Option<String> = row.get(4)?;
            Ok(WorkerQuestionRow {
                task_id: row.get(0)?,
                run_id: row.get(1)?,
                thread_id: row.get(2)?,
                title: row.get(3)?,
                question: text
                    .as_deref()
                    .and_then(crate::orchestrate::worker_question)
                    .unwrap_or_else(|| "worker needs input".to_string()),
                created_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Record the reviewer verdict for one task. Reviews are written after the
    /// task row exists so a reviewer failure cannot lose the worker result.
    pub fn set_orchestration_task_review(
        &self,
        run_id: &str,
        id: &str,
        status: &str,
        text: Option<&str>,
        reviewed_at: &str,
    ) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_tasks SET review_status = ?, review_text = ?, reviewed_at = ? WHERE run_id = ? AND id = ?",
            params![status, text, reviewed_at, run_id, id],
        )?;
        Ok(())
    }

    pub fn update_orchestration_task_failure(
        &self,
        id: &str,
        status: &str,
        text: Option<&str>,
        error: &str,
    ) -> Result<()> {
        self.write_execute(
            "UPDATE orchestration_tasks SET status = ?, text = ?, error = ?, finished_at = ? WHERE id = ?",
            params![status, text, error, now_iso(), id],
        )?;
        Ok(())
    }

    pub fn update_orchestration_task_success(
        &self,
        id: &str,
        text: Option<&str>,
        commit_sha: Option<&str>,
        clear_markers: bool,
    ) -> Result<()> {
        let finished_at = now_iso();
        if clear_markers {
            self.write_execute(
                "UPDATE orchestration_tasks SET status = 'completed', text = ?, error = NULL, commit_sha = COALESCE(?, commit_sha), finished_at = ?, merged_at = NULL, pr_url = NULL, review_status = 'pending', review_text = NULL, reviewed_at = NULL WHERE id = ?",
                params![text, commit_sha, finished_at, id],
            )?;
        } else {
            self.write_execute(
                "UPDATE orchestration_tasks SET status = 'completed', text = ?, error = NULL, commit_sha = COALESCE(?, commit_sha), finished_at = ? WHERE id = ?",
                params![text, commit_sha, finished_at, id],
            )?;
        }
        Ok(())
    }

    pub fn update_orchestration_task_needs_input(
        &self,
        id: &str,
        text: Option<&str>,
        commit_sha: Option<&str>,
        clear_markers: bool,
    ) -> Result<()> {
        let finished_at = now_iso();
        if clear_markers {
            self.write_execute(
                "UPDATE orchestration_tasks SET status = 'needs_input', text = ?, error = NULL, commit_sha = COALESCE(?, commit_sha), finished_at = ?, merged_at = NULL, pr_url = NULL, review_status = 'pending', review_text = NULL, reviewed_at = NULL WHERE id = ?",
                params![text, commit_sha, finished_at, id],
            )?;
        } else {
            self.write_execute(
                "UPDATE orchestration_tasks SET status = 'needs_input', text = ?, error = NULL, commit_sha = COALESCE(?, commit_sha), finished_at = ? WHERE id = ?",
                params![text, commit_sha, finished_at, id],
            )?;
        }
        Ok(())
    }

    pub fn refresh_orchestration_run_status(&self, run_id: &str) -> Result<()> {
        let tasks = self.list_orchestration_tasks(run_id)?;
        if tasks.is_empty() {
            return Ok(());
        }
        let completed = tasks
            .iter()
            .filter(|task| task.status == "completed")
            .count();
        let cancelled = tasks.iter().any(|task| task.status == "cancelled");
        let needs_input = tasks.iter().any(|task| task.status == "needs_input");
        let running = tasks.iter().any(|task| task.status == "running");
        let blocked_reviews = tasks.iter().any(|task| {
            matches!(
                task.review_status.as_deref(),
                Some("pending") | Some("request_changes") | Some("failed")
            )
        });
        let status = if running {
            "running"
        } else if cancelled {
            "cancelled"
        } else if needs_input {
            "needs_input"
        } else if blocked_reviews {
            "needs_review"
        } else if completed == tasks.len() {
            "completed"
        } else if completed == 0 {
            "failed"
        } else {
            "partial"
        };
        self.write_execute(
            "UPDATE orchestration_runs SET status = ?, finished_at = ? WHERE id = ?",
            params![
                status,
                if status == "running" {
                    None
                } else {
                    Some(now_iso())
                },
                run_id
            ],
        )?;
        Ok(())
    }

    /// Imports a CLI transcript discovered by the scanner as a new thread.
    /// The session's own cwd and model win; the thread's values are the
    /// fallbacks when the transcript carried neither.
    pub fn import_discovered_session(
        &self,
        session: &crate::scanner::DiscoveredSession,
        fallback_cwd: &str,
        fallback_model: &str,
    ) -> Result<ThreadRow> {
        let messages: Vec<ImportedMessage> = session
            .messages
            .iter()
            .map(|message| ImportedMessage {
                role: if message.role == "user" {
                    "user"
                } else {
                    "assistant"
                },
                text: message.text.clone(),
                created_at: message.created_at.clone(),
            })
            .collect();
        let thread = self.import_thread_with_context(
            NewThread {
                title: session.title.clone(),
                cwd: session
                    .cwd
                    .clone()
                    .unwrap_or_else(|| fallback_cwd.to_string()),
                provider_key: None,
                current_provider: session.provider,
                current_model: session
                    .model
                    .clone()
                    .or_else(|| Some(fallback_model.to_string())),
            },
            &session.native_session_id,
            if session.provider == ProviderId::Codex {
                Some(session.path.to_string_lossy().to_string())
            } else {
                None
            },
            &messages,
            session.context_tokens,
        )?;
        Ok(thread)
    }

    pub fn import_thread(
        &self,
        input: NewThread,
        native_session_id: &str,
        rollout_path: Option<String>,
        messages: &[ImportedMessage],
    ) -> Result<ThreadRow> {
        self.import_thread_with_context(input, native_session_id, rollout_path, messages, None)
    }

    /// Imports a CLI transcript as a new thread. The transcript's context
    /// sample is written in the same transaction as the provider session row,
    /// so a failed write cannot leave the session marked imported without its
    /// usage.
    fn import_thread_with_context(
        &self,
        input: NewThread,
        native_session_id: &str,
        rollout_path: Option<String>,
        messages: &[ImportedMessage],
        context_tokens: Option<i64>,
    ) -> Result<ThreadRow> {
        let now = now_iso();
        let thread = self.create_thread_with_id(input, Uuid::new_v4().to_string())?;
        let tx = self.write()?;
        tx.execute(
            "DELETE FROM deleted_native_sessions WHERE provider = ? AND native_session_id = ?",
            params![thread.current_provider.as_str(), native_session_id],
        )?;
        tx.execute(
            "INSERT INTO provider_sessions (thread_id, provider, native_session_id, model, rollout_path, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            params![
                thread.id,
                thread.current_provider.as_str(),
                native_session_id,
                thread.current_model,
                rollout_path,
                now
            ],
        )?;
        let mut turn = 0i64;
        for message in messages {
            if message.role == "user" {
                turn += 1;
            }
            tx.execute(
                "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![
                    thread.id,
                    turn,
                    message.role,
                    thread.current_provider.as_str(),
                    thread.current_model,
                    message.text,
                    message.created_at
                ],
            )?;
        }
        if let Some(tokens) = context_tokens {
            tx.execute(
                "UPDATE threads SET context_used = ?, context_model = ? WHERE id = ?",
                params![tokens, thread.current_model, thread.id],
            )?;
        }
        tx.commit()?;
        Ok(thread)
    }
}

pub struct ImportedMessage {
    pub role: &'static str,
    pub text: String,
    pub created_at: String,
}

/// The later of the stored and requested instants, in the same UTC millisecond
/// form the grant mint writes. An unparseable stored value preserves nothing,
/// so the requested instant wins; an unparseable request leaves the row alone.
fn later_expiry(stored: &str, requested: &str) -> String {
    let format = |instant: &chrono::DateTime<chrono::Utc>| {
        instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    match (
        stored.parse::<chrono::DateTime<chrono::Utc>>(),
        requested.parse::<chrono::DateTime<chrono::Utc>>(),
    ) {
        (Ok(stored), Ok(requested)) => format(&stored.max(requested)),
        (_, Ok(requested)) => format(&requested),
        (_, Err(_)) => stored.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_audit_event(action: &str) -> NewAuditEvent {
        NewAuditEvent {
            actor: "host_terminal".into(),
            environment: "installation".into(),
            target: None,
            thread_id: None,
            action: action.into(),
            scope: "admin".into(),
            confirmation: "host_terminal".into(),
            payload_digest: "a".repeat(64),
            result: "ok".into(),
            retention: "durable".into(),
            metadata: None,
        }
    }

    fn sample_grant(grant_id: &str) -> GrantRow {
        GrantRow {
            grant_id: grant_id.into(),
            installation_id: "installation".into(),
            secret_hash: "hash".into(),
            scopes: vec!["read".into()],
            permission_ceiling: "default".into(),
            project_allowlist: Vec::new(),
            issued_at: now_iso(),
            expires_at: now_iso(),
            revoked_at: None,
            label: None,
        }
    }

    #[test]
    fn a_thread_context_window_round_trips_with_its_model() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "context".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("claude-opus-5-5".into()),
            })
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, None, None)
        );
        store
            .set_thread_context(
                &thread.id,
                Some(200_000),
                Some(85_000),
                Some("claude-opus-5-5"),
            )
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (
                Some(200_000),
                Some(85_000),
                Some("claude-opus-5-5".to_string())
            )
        );
        store
            .set_thread_context(&thread.id, None, None, None)
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, None, None)
        );
    }

    #[test]
    fn a_model_or_provider_change_clears_the_stored_context() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "context".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("claude-opus-5-5".into()),
            })
            .unwrap();
        let set = |model: &str| {
            store
                .set_thread_context(&thread.id, Some(200_000), Some(85_000), Some(model))
                .unwrap();
        };
        set("claude-opus-5-5");
        store
            .set_thread_model(&thread.id, "claude-sonnet-5")
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, None, None)
        );
        set("claude-sonnet-5");
        store
            .set_thread_provider(&thread.id, ProviderId::Codex, Some("gpt-5".into()))
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, None, None)
        );
        set("gpt-5");
        store
            .apply_thread_switch(
                &thread.id,
                ProviderId::Claude,
                "work",
                "claude-opus-5-5",
                None,
            )
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, None, None)
        );
    }

    #[test]
    fn an_effort_only_or_same_model_update_keeps_the_stored_context() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "context".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("claude-opus-5-5".into()),
            })
            .unwrap();
        store
            .set_thread_context(
                &thread.id,
                Some(200_000),
                Some(85_000),
                Some("claude-opus-5-5"),
            )
            .unwrap();
        let kept = (
            Some(200_000),
            Some(85_000),
            Some("claude-opus-5-5".to_string()),
        );
        store
            .set_thread_provider_keep_model(&thread.id, ProviderId::Claude)
            .unwrap();
        assert_eq!(store.thread_context(&thread.id).unwrap(), kept);
        store
            .set_thread_provider(
                &thread.id,
                ProviderId::Claude,
                Some("claude-opus-5-5".into()),
            )
            .unwrap();
        assert_eq!(store.thread_context(&thread.id).unwrap(), kept);
        store
            .set_thread_model(&thread.id, "claude-opus-5-5")
            .unwrap();
        assert_eq!(store.thread_context(&thread.id).unwrap(), kept);
        store
            .set_thread_provider_keep_model(&thread.id, ProviderId::Codex)
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, None, None)
        );
    }

    #[test]
    fn an_imported_claude_session_keeps_its_context_usage() {
        let store = BatonStore::memory().unwrap();
        let session = crate::scanner::DiscoveredSession {
            provider: ProviderId::Claude,
            native_session_id: "claude-context".into(),
            title: "Imported".into(),
            model: Some("claude-sonnet-5".into()),
            cwd: Some("/work".into()),
            path: std::path::PathBuf::from("/tmp/claude.jsonl"),
            last_active_ms: 0,
            messages: vec![crate::scanner::DiscoveredMessage {
                role: "user".into(),
                text: "Fix it".into(),
                created_at: "2026-12-01T10:00:00.000Z".into(),
            }],
            context_tokens: Some(300_502),
            export: None,
        };
        let thread = store
            .import_discovered_session(&session, "/fallback", "fallback-model")
            .unwrap();
        assert_eq!(
            store.thread_context(&thread.id).unwrap(),
            (None, Some(300_502), Some("claude-sonnet-5".to_string()))
        );

        let mut bare = session.clone();
        bare.native_session_id = "claude-bare".into();
        bare.context_tokens = None;
        let bare_thread = store
            .import_discovered_session(&bare, "/fallback", "fallback-model")
            .unwrap();
        assert_eq!(
            store.thread_context(&bare_thread.id).unwrap(),
            (None, None, None)
        );
    }

    #[test]
    fn schedules_round_trip_and_claim_once() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-27T10:15:00.000Z",
            )
            .unwrap();
        assert_eq!(store.list_schedules().unwrap().len(), 1);
        assert!(store
            .due_schedules_at("2026-11-27T10:14:59.000Z")
            .unwrap()
            .is_empty());
        let due = store.due_schedules_at("2026-11-27T10:15:00.000Z").unwrap();
        assert_eq!(due.len(), 1);
        assert!(store
            .claim_schedule(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T10:30:00.000Z",
                "2026-11-27T10:15:00.000Z"
            )
            .unwrap());
        assert!(!store
            .claim_schedule(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T10:45:00.000Z",
                "2026-11-27T10:15:00.000Z"
            )
            .unwrap());
        let rows = store.list_schedules().unwrap();
        assert_eq!(rows[0].next_run_at, "2026-11-27T10:30:00.000Z");
        assert_eq!(
            rows[0].last_run_at.as_deref(),
            Some("2026-11-27T10:15:00.000Z")
        );
        assert_eq!(
            rows[0].claimed_at.as_deref(),
            Some("2026-11-27T10:15:00.000Z")
        );
        assert!(store
            .accept_schedule_claim(&row.id, "2026-11-27T10:30:00.000Z")
            .unwrap());
        assert_eq!(store.list_schedules().unwrap()[0].claimed_at, None);
        assert!(store.remove_schedule(&row.id).unwrap());
        assert!(store.list_schedules().unwrap().is_empty());
    }

    #[test]
    fn a_released_schedule_claim_restores_the_due_run() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-27T10:15:00.000Z",
            )
            .unwrap();
        assert!(store
            .claim_schedule(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T10:30:00.000Z",
                "2026-11-27T10:15:00.000Z"
            )
            .unwrap());
        assert!(
            !store
                .release_schedule_claim(
                    &row.id,
                    row.last_run_at.as_deref(),
                    &row.next_run_at,
                    "2026-11-27T10:45:00.000Z"
                )
                .unwrap(),
            "a stale claim cannot release a later one"
        );
        assert!(store
            .release_schedule_claim(
                &row.id,
                row.last_run_at.as_deref(),
                &row.next_run_at,
                "2026-11-27T10:30:00.000Z"
            )
            .unwrap());
        let rows = store.list_schedules().unwrap();
        assert_eq!(rows[0].next_run_at, row.next_run_at);
        assert_eq!(rows[0].last_run_at, None, "a released claim records no run");
        assert_eq!(
            rows[0].claimed_at, None,
            "a released claim clears its lease"
        );
        assert_eq!(
            store.due_schedules_at(&row.next_run_at).unwrap().len(),
            1,
            "the restored row is due again"
        );
    }

    #[test]
    fn a_paused_schedule_and_its_audit_commit_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-27T10:15:00.000Z",
            )
            .unwrap();
        let event = crate::audit::event(
            crate::audit::SCHEDULER_ACTOR,
            "test",
            Some(&row.id),
            Some(&thread.id),
            crate::audit::AuditAction::SchedulePause,
            &serde_json::json!({"reason": "its thread is archived"}),
        )
        .unwrap();
        assert!(store.pause_schedule_with_audit(&row.id, &event).unwrap());
        let rows = store.list_schedules().unwrap();
        assert!(!rows[0].enabled);
        assert_eq!(rows[0].next_run_at, row.next_run_at);
        let audit = store.list_audit_events(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "schedule.pause");
        assert!(!store.pause_schedule_with_audit(&row.id, &event).unwrap());
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_reclaimed_schedule_claim_restores_the_due_run() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-27T10:15:00.000Z",
            )
            .unwrap();
        assert!(store
            .claim_schedule(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T10:30:00.000Z",
                "2026-11-27T10:15:01.000Z"
            )
            .unwrap());
        assert_eq!(
            store
                .due_schedules_at("2026-11-27T10:20:00.000Z")
                .unwrap()
                .len(),
            0,
            "a claimed row is not due"
        );
        assert_eq!(store.reclaim_orphaned_schedule_claims().unwrap(), 1);
        let rows = store.list_schedules().unwrap();
        assert_eq!(rows[0].next_run_at, row.next_run_at);
        assert_eq!(rows[0].last_run_at, None);
        assert_eq!(rows[0].claimed_at, None);
        assert_eq!(
            store
                .due_schedules_at("2026-11-27T10:20:00.000Z")
                .unwrap()
                .len(),
            1,
            "the reclaimed row is due again"
        );
        assert_eq!(store.reclaim_orphaned_schedule_claims().unwrap(), 0);
    }

    #[test]
    fn replacing_the_queue_preserves_a_follow_up_added_after_the_snapshot() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queued".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.enqueue_message(&thread.id, "first").unwrap();
        let snapshot = store.list_queued_messages(&thread.id).unwrap();
        assert_eq!(snapshot.len(), 1);
        store.enqueue_message(&thread.id, "from mcp").unwrap();
        store
            .replace_queued_messages(&thread.id, &["edited".to_string()], snapshot.len())
            .unwrap();
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["from mcp".to_string(), "edited".to_string()]
        );
        store
            .replace_queued_messages(
                &thread.id,
                &["a".to_string(), "b".to_string()],
                store.list_queued_messages(&thread.id).unwrap().len(),
            )
            .unwrap();
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn a_disabled_skill_is_per_project_and_can_be_enabled_again() {
        let store = BatonStore::memory().unwrap();
        let event = |disabled: bool| {
            crate::audit::event(
                crate::audit::TUI_ACTOR,
                "test",
                Some("demo"),
                None,
                crate::audit::AuditAction::SkillToggle,
                &serde_json::json!({"project_root": "/repo", "disabled": disabled}),
            )
            .unwrap()
        };
        store
            .set_skill_disabled_with_audit("/repo", "demo", true, &event(true))
            .unwrap();
        let disabled = store.disabled_skills("/repo").unwrap();
        assert!(disabled.contains("demo"));
        assert!(store.disabled_skills("/other").unwrap().is_empty());
        store
            .set_skill_disabled_with_audit("/repo", "demo", false, &event(false))
            .unwrap();
        assert!(store.disabled_skills("/repo").unwrap().is_empty());
        let audit = store.list_audit_events(10).unwrap();
        assert_eq!(audit.len(), 2);
        assert!(audit.iter().all(|row| row.action == "skill.toggle"));
    }

    #[test]
    fn a_queued_message_and_its_audit_commit_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queued".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let event = crate::audit::event(
            crate::audit::MCP_STDIO_ACTOR,
            "test",
            Some(&thread.id),
            Some(&thread.id),
            crate::audit::AuditAction::QueueAdd,
            &serde_json::json!({"thread_id": thread.id, "bytes": 8}),
        )
        .unwrap();
        store
            .enqueue_message_with_audit(&thread.id, "follow up", &event)
            .unwrap();
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["follow up".to_string()]
        );
        let audit = store.list_audit_events(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "queue.add");
        assert_eq!(audit[0].scope, crate::audit::OPERATE_SCOPE);
    }

    #[test]
    fn queue_add_and_clear_are_idempotent_with_audit() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queued".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let add_event = crate::audit::event(
            crate::audit::MCP_STDIO_ACTOR,
            "test",
            Some(&thread.id),
            Some(&thread.id),
            crate::audit::AuditAction::QueueAdd,
            &serde_json::json!({"thread_id": thread.id, "bytes": 8}),
        )
        .unwrap();
        let add_body = serde_json::json!({"thread_id": thread.id, "queued": true}).to_string();
        let added = store
            .enqueue_message_with_audit_idempotent(
                &thread.id,
                "follow up",
                "queue-add-1",
                "queue-add",
                &add_body,
                &add_event,
            )
            .unwrap();
        let crate::store::QueueAddOutcome::Added { id, .. } = added else {
            panic!("first add must insert: {added:?}");
        };
        assert!(id > 0);
        let replay = store
            .enqueue_message_with_audit_idempotent(
                &thread.id,
                "follow up",
                "queue-add-1",
                "queue-add",
                &add_body,
                &add_event,
            )
            .unwrap();
        assert_eq!(
            replay,
            crate::store::QueueAddOutcome::Replayed(add_body.clone())
        );
        let conflict = store
            .enqueue_message_with_audit_idempotent(
                &thread.id,
                "follow up",
                "queue-add-1",
                "other",
                &add_body,
                &add_event,
            )
            .unwrap();
        assert!(matches!(
            conflict,
            crate::store::QueueAddOutcome::Conflict(_)
        ));
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["follow up".to_string()]
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        let clear_event = crate::audit::event(
            crate::audit::MCP_STDIO_ACTOR,
            "test",
            Some(&thread.id),
            Some(&thread.id),
            crate::audit::AuditAction::QueueClear,
            &serde_json::json!({"thread_id": thread.id, "clear": true}),
        )
        .unwrap();
        let clear_body = serde_json::json!({"thread_id": thread.id, "cleared": true}).to_string();
        let cleared = store
            .clear_queued_messages_with_audit_idempotent(
                &thread.id,
                "queue-clear-1",
                "queue-clear",
                &clear_body,
                &clear_event,
            )
            .unwrap();
        assert!(matches!(
            cleared,
            crate::store::QueueClearOutcome::Cleared { count: 1, .. }
        ));
        let replay = store
            .clear_queued_messages_with_audit_idempotent(
                &thread.id,
                "queue-clear-1",
                "queue-clear",
                &clear_body,
                &clear_event,
            )
            .unwrap();
        assert_eq!(
            replay,
            crate::store::QueueClearOutcome::Replayed(clear_body)
        );
        assert!(store.list_queued_messages(&thread.id).unwrap().is_empty());
        let audit = store.list_audit_events(10).unwrap();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0].action, "queue.clear", "newest audit row first");
        assert_eq!(audit[1].action, "queue.add");
    }

    #[test]
    fn a_skipped_schedule_advances_without_recording_a_run() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-27T10:15:00.000Z",
            )
            .unwrap();
        assert!(store
            .skip_schedule(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T10:45:00.000Z"
            )
            .unwrap());
        let rows = store.list_schedules().unwrap();
        assert_eq!(rows[0].next_run_at, "2026-11-27T10:45:00.000Z");
        assert_eq!(rows[0].last_run_at, None);
        assert!(!store
            .skip_schedule(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T11:00:00.000Z"
            )
            .unwrap());
    }

    #[test]
    fn a_skipped_schedule_and_its_audit_commit_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "*/15 * * * *",
                "2026-11-27T10:15:00.000Z",
            )
            .unwrap();
        let event = crate::audit::event(
            crate::audit::SCHEDULER_ACTOR,
            "test",
            Some(&row.id),
            Some(&thread.id),
            crate::audit::AuditAction::ScheduleSkip,
            &serde_json::json!({"policy": "skip"}),
        )
        .unwrap();
        assert!(store
            .skip_schedule_with_audit(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T10:45:00.000Z",
                &event
            )
            .unwrap());
        let rows = store.list_schedules().unwrap();
        assert_eq!(rows[0].next_run_at, "2026-11-27T10:45:00.000Z");
        assert_eq!(rows[0].last_run_at, None);
        let audit = store.list_audit_events(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "schedule.skip");

        assert!(!store
            .skip_schedule_with_audit(
                &row.id,
                "2026-11-27T10:15:00.000Z",
                "2026-11-27T11:00:00.000Z",
                &event
            )
            .unwrap());
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_schema_20_store_gains_the_pending_resume_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(store.list_pending_resumes().unwrap().is_empty());
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE pending_resumes; PRAGMA user_version = 20;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert!(store.list_pending_resumes().unwrap().is_empty());
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn memory_import_decisions_round_trip_and_replace() {
        let store = BatonStore::memory().unwrap();
        assert_eq!(store.memory_import_decision("/repo").unwrap(), None);
        store
            .set_memory_import_decision("/repo", "approved", "2026-12-13T00:00:00.000Z")
            .unwrap();
        assert_eq!(
            store.memory_import_decision("/repo").unwrap().as_deref(),
            Some("approved")
        );
        store
            .set_memory_import_decision("/repo", "declined", "2026-12-13T00:01:00.000Z")
            .unwrap();
        assert_eq!(
            store.memory_import_decision("/repo").unwrap().as_deref(),
            Some("declined")
        );
        assert!(store
            .set_memory_import_decision("/repo", "maybe", "later")
            .is_err());
    }

    #[test]
    fn a_schema_22_store_gains_the_memory_import_approvals_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert_eq!(store.memory_import_decision("/repo").unwrap(), None);
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE memory_import_approvals; PRAGMA user_version = 22;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(store.memory_import_decision("/repo").unwrap(), None);
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_schema_23_store_gains_the_profile_cooldowns_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(store.list_profile_cooldowns().unwrap().is_empty());
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE profile_cooldowns; PRAGMA user_version = 23;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert!(store.list_profile_cooldowns().unwrap().is_empty());
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn live_replies_set_read_cap_and_clear() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "live".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.set_live_reply(&thread.id, "partial").unwrap();
        assert_eq!(
            store.live_reply(&thread.id).unwrap().as_deref(),
            Some("partial")
        );
        store
            .set_live_reply(
                &thread.id,
                &"x".repeat(BatonStore::MAX_LIVE_TEXT_BYTES + 32),
            )
            .unwrap();
        let capped = store.live_reply(&thread.id).unwrap().unwrap();
        assert_eq!(capped.len(), BatonStore::MAX_LIVE_TEXT_BYTES);
        assert!(capped.bytes().all(|byte| byte == b'x'));
        store.clear_live_reply(&thread.id).unwrap();
        assert_eq!(store.live_reply(&thread.id).unwrap(), None);
        let second = store
            .create_thread(NewThread {
                title: "second".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.set_live_reply(&thread.id, "a").unwrap();
        store.set_live_reply(&second.id, "b").unwrap();
        store.clear_live_replies().unwrap();
        assert_eq!(store.live_reply(&thread.id).unwrap(), None);
        assert_eq!(store.live_reply(&second.id).unwrap(), None);
    }

    #[test]
    fn a_stale_live_reply_is_not_served() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "live".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.set_live_reply(&thread.id, "old").unwrap();
        store
            .db
            .execute(
                "UPDATE live_replies SET updated_at = '2020-01-01T00:00:00Z' WHERE thread_id = ?",
                params![thread.id],
            )
            .unwrap();
        assert_eq!(store.live_reply(&thread.id).unwrap(), None);
    }

    #[test]
    fn a_schema_24_store_gains_the_live_replies_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            BatonStore::open(&path).unwrap();
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE live_replies; PRAGMA user_version = 24;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "live".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.set_live_reply(&thread.id, "partial").unwrap();
        assert_eq!(
            store.live_reply(&thread.id).unwrap().as_deref(),
            Some("partial")
        );
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn profile_sign_outs_round_trip_and_clear() {
        let store = BatonStore::memory().unwrap();
        assert!(store.list_profile_sign_outs().unwrap().is_empty());
        store
            .mark_profile_signed_out(ProviderId::Codex, "work")
            .unwrap();
        store
            .mark_profile_signed_out(ProviderId::Claude, "")
            .unwrap();
        let rows = store.list_profile_sign_outs().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].provider, ProviderId::Claude);
        assert_eq!(rows[0].profile, "");
        assert_eq!(rows[1].provider, ProviderId::Codex);
        assert_eq!(rows[1].profile, "work");
        store
            .clear_profile_signed_out(ProviderId::Codex, "work")
            .unwrap();
        let rows = store.list_profile_sign_outs().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, ProviderId::Claude);
    }

    #[test]
    fn clear_profile_signed_out_for_matches_the_digest() {
        let store = BatonStore::memory().unwrap();
        store
            .mark_profile_signed_out_for(ProviderId::Codex, "work", Some("aaaaaaaaaaaaaaaa"))
            .unwrap();
        store
            .clear_profile_signed_out_for(ProviderId::Codex, "work", Some("bbbbbbbbbbbbbbbb"))
            .unwrap();
        let rows = store.list_profile_sign_outs().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].codex_profile_digest.as_deref(),
            Some("aaaaaaaaaaaaaaaa")
        );
        store
            .clear_profile_signed_out_for(ProviderId::Codex, "work", Some("aaaaaaaaaaaaaaaa"))
            .unwrap();
        assert!(store.list_profile_sign_outs().unwrap().is_empty());
        store
            .mark_profile_signed_out_for(ProviderId::Codex, "", None)
            .unwrap();
        store
            .clear_profile_signed_out_for(ProviderId::Codex, "", Some("aaaaaaaaaaaaaaaa"))
            .unwrap();
        assert_eq!(store.list_profile_sign_outs().unwrap().len(), 1);
        store
            .clear_profile_signed_out_for(ProviderId::Codex, "", None)
            .unwrap();
        assert!(store.list_profile_sign_outs().unwrap().is_empty());
    }

    #[test]
    fn a_current_version_store_repairs_a_missing_profile_sign_outs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE profile_sign_outs;").unwrap();
        drop(db);
        let store = BatonStore::open(&path).unwrap();
        assert!(store.list_profile_sign_outs().unwrap().is_empty());
    }

    #[test]
    fn profile_cooldowns_extend_move_and_clear() {
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown(ProviderId::Codex, "work", "2026-12-14T12:00:00Z")
            .unwrap();
        store
            .set_profile_cooldown(ProviderId::Codex, "", "2026-12-14T10:00:00Z")
            .unwrap();
        store
            .set_profile_cooldown(ProviderId::Codex, "work", "2026-12-14T11:00:00Z")
            .unwrap();
        let rows = store.list_profile_cooldowns().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].profile, "");
        assert_eq!(rows[0].until, "2026-12-14T10:00:00Z");
        assert_eq!(rows[1].profile, "work");
        assert_eq!(
            rows[1].until, "2026-12-14T12:00:00Z",
            "an earlier cooldown must not shorten a later one"
        );
        store
            .mark_profile_signed_out(ProviderId::Codex, "work")
            .unwrap();
        assert_eq!(store.list_profile_sign_outs().unwrap().len(), 1);
        store
            .rename_profile_references(ProviderId::Codex, "work", "office")
            .unwrap();
        let rows = store.list_profile_cooldowns().unwrap();
        assert_eq!(rows[1].profile, "office");
        assert_eq!(
            store.list_profile_sign_outs().unwrap()[0].profile,
            "office",
            "a rename moves the sign-out with the profile"
        );
        store
            .clear_profile_references(ProviderId::Codex, "office")
            .unwrap();
        let rows = store.list_profile_cooldowns().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(
            store.list_profile_sign_outs().unwrap().is_empty(),
            "deleting a profile clears its sign-out"
        );
        store.clear_profile_cooldown(ProviderId::Codex, "").unwrap();
        assert!(store.list_profile_cooldowns().unwrap().is_empty());
    }

    #[test]
    fn pending_resumes_round_trip_replace_and_drop_at_due_time() {
        let store = BatonStore::memory().unwrap();
        let row = PendingResumeRow {
            thread_id: "t1".to_string(),
            turn: 3,
            provider: ProviderKey::from(ProviderId::Codex),
            prompt: "continue".to_string(),
            due_at: 100,
            reset_stamp: 100,
            created_at: "2026-12-06T00:00:00.000Z".to_string(),
        };
        store.save_pending_resume(&row).unwrap();
        let mut later = row.clone();
        later.due_at = 200;
        later.prompt = "later".to_string();
        store.save_pending_resume(&later).unwrap();
        let rows = store.list_pending_resumes().unwrap();
        assert_eq!(rows.len(), 1, "one row per thread");
        assert_eq!(rows[0].prompt, "later");
        assert_eq!(
            rows[0].provider,
            ProviderKey::from(ProviderId::Codex),
            "the provider keeps its stored name"
        );
        assert!(store.due_pending_resumes(199).unwrap().is_empty());
        assert_eq!(store.due_pending_resumes(200).unwrap().len(), 1);
        assert!(store.remove_pending_resume("t1").unwrap());
        assert!(!store.remove_pending_resume("t1").unwrap());
        assert!(store.list_pending_resumes().unwrap().is_empty());
    }

    #[test]
    fn a_paused_schedule_leaves_the_due_query_until_it_resumes() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let due = "2026-11-27T10:15:00.000Z";
        let row = store
            .add_schedule(&thread.id, "run it", "*/15 * * * *", due)
            .unwrap();
        assert!(store.pause_schedule(&row.id).unwrap());
        assert!(!store.pause_schedule(&row.id).unwrap());
        assert!(store.due_schedules_at(due).unwrap().is_empty());
        assert!(!store
            .claim_schedule(&row.id, due, "2026-11-27T10:30:00.000Z", due)
            .unwrap());
        let paused = &store.list_schedules().unwrap()[0];
        assert!(!paused.enabled);
        assert_eq!(paused.next_run_at, due);
        assert!(store
            .resume_schedule(&row.id, "2026-11-27T12:00:00.000Z")
            .unwrap());
        assert!(!store
            .resume_schedule(&row.id, "2026-11-27T12:15:00.000Z")
            .unwrap());
        let resumed = &store.list_schedules().unwrap()[0];
        assert!(resumed.enabled);
        assert_eq!(resumed.next_run_at, "2026-11-27T12:00:00.000Z");
        assert!(store.due_schedules_at(due).unwrap().is_empty());
        assert_eq!(
            store
                .due_schedules_at("2026-11-27T12:00:00.000Z")
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_schedule_claim_requires_the_expected_due_time() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "scheduled".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let row = store
            .add_schedule(
                &thread.id,
                "run it",
                "0 * * * *",
                "2026-11-27T10:00:00.000Z",
            )
            .unwrap();
        assert!(!store
            .claim_schedule(
                &row.id,
                "2026-11-27T09:00:00.000Z",
                "2026-11-27T11:00:00.000Z",
                "2026-11-27T09:00:00.000Z"
            )
            .unwrap());
        assert!(store
            .claim_schedule(
                &row.id,
                "2026-11-27T10:00:00.000Z",
                "2026-11-27T11:00:00.000Z",
                "2026-11-27T10:00:00.000Z"
            )
            .unwrap());
    }

    #[test]
    fn open_sets_wal_and_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            thread_for_archive(&store, "wal");
        }
        let db = Connection::open(&path).unwrap();
        let journal: String = db
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal.to_ascii_lowercase(), "wal");
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn idempotency_claims_replay_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(store
                .replay_idempotent_request("key", "submit")
                .unwrap()
                .is_none());
            assert!(store
                .claim_idempotent_request("key", "submit", "thread", r#"{"accepted":true}"#)
                .unwrap()
                .is_none());
            assert_eq!(
                store
                    .replay_idempotent_request("key", "submit")
                    .unwrap()
                    .as_deref(),
                Some(r#"{"accepted":true}"#)
            );
            assert_eq!(
                store
                    .claim_idempotent_request("key", "submit", "thread", r#"{"accepted":false}"#)
                    .unwrap()
                    .as_deref(),
                Some(r#"{"accepted":true}"#)
            );

            let error = store
                .replay_idempotent_request("key", "cancel")
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("idempotency key was used for submit, not cancel"),
                "{error}"
            );
            let error = store
                .claim_idempotent_request("key", "cancel", "thread", "{}")
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("idempotency key was used for submit, not cancel"),
                "{error}"
            );

            store.forget_idempotent_request("key", "cancel").unwrap();
            assert!(store
                .replay_idempotent_request("key", "submit")
                .unwrap()
                .is_some());
            store.forget_idempotent_request("key", "submit").unwrap();
            assert!(store
                .replay_idempotent_request("key", "submit")
                .unwrap()
                .is_none());

            store
                .write_execute(
                    "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?, ?, ?, ?, ?)",
                    params![
                        "stale",
                        "submit",
                        "thread",
                        r#"{"accepted":true}"#,
                        "2000-01-01T00:00:00.000Z"
                    ],
                )
                .unwrap();
            assert!(
                store
                    .replay_idempotent_request("stale", "submit")
                    .unwrap()
                    .is_none(),
                "a claim past its retention window does not replay"
            );
            assert!(store
                .claim_idempotent_request("fresh", "submit", "thread", r#"{"accepted":true}"#)
                .unwrap()
                .is_none());
            assert!(
                store
                    .replay_idempotent_request("stale", "submit")
                    .unwrap()
                    .is_none(),
                "a claim past its retention window is dropped"
            );

            assert!(store
                .claim_idempotent_request("reopen", "submit", "thread", r#"{"accepted":true}"#)
                .unwrap()
                .is_none());
        }
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(
            store
                .replay_idempotent_request("reopen", "submit")
                .unwrap()
                .as_deref(),
            Some(r#"{"accepted":true}"#),
            "a completed claim survives reopening the store"
        );
    }

    #[test]
    fn slash_history_keeps_the_most_recent_twenty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            store.record_slash_use("/help").unwrap();
            store.record_slash_use("/model").unwrap();
            store.record_slash_use("/help").unwrap();
            assert_eq!(
                store.recent_slash_commands().unwrap(),
                vec!["/help".to_string(), "/model".to_string()],
                "a repeat moves the command back to the front"
            );
            for index in 0..25 {
                store.record_slash_use(&format!("/cmd{index}")).unwrap();
            }
            let recent = store.recent_slash_commands().unwrap();
            assert_eq!(recent.len(), 20, "the table keeps a bounded window");
            assert_eq!(recent[0], "/cmd24");
            assert_eq!(recent[19], "/cmd5");
        }
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(
            store.recent_slash_commands().unwrap()[0],
            "/cmd24",
            "the order survives reopening the store"
        );
    }

    #[test]
    fn a_store_without_slash_history_gets_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            store.record_slash_use("/help").unwrap();
        }
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("DROP TABLE slash_history;").unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        store.record_slash_use("/model").unwrap();
        assert_eq!(
            store.recent_slash_commands().unwrap(),
            vec!["/model".to_string()],
            "reopening a current-schema store recreates the missing table"
        );
    }

    fn auto_vacuum_mode(store: &BatonStore) -> i64 {
        store
            .db
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap()
    }

    fn freelist_count(store: &BatonStore) -> i64 {
        store
            .db
            .query_row("PRAGMA freelist_count", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_fresh_store_uses_incremental_auto_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(auto_vacuum_mode(&store), 2);
    }

    #[test]
    fn an_existing_store_keeps_its_auto_vacuum_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE legacy (id INTEGER);")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(auto_vacuum_mode(&store), 0);
    }

    #[test]
    fn compact_and_rewind_return_free_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        let big = "x".repeat(32 * 1024);
        let compact = store
            .create_thread(NewThread {
                title: "compact".into(),
                cwd: "/tmp/compact".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        for turn in 1..=20 {
            store
                .add_message(&compact.id, turn, "assistant", None, None, &big)
                .unwrap();
        }
        store.compact_thread(&compact.id, "summary").unwrap();
        assert_eq!(
            freelist_count(&store),
            0,
            "compaction must return every freed page"
        );

        let rewind = store
            .create_thread(NewThread {
                title: "rewind".into(),
                cwd: "/tmp/rewind".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        for turn in 1..=20 {
            store
                .add_message(&rewind.id, turn, "assistant", None, None, &big)
                .unwrap();
        }
        store.rewind_thread(&rewind.id, 2).unwrap();
        assert_eq!(
            freelist_count(&store),
            0,
            "rewind must return every freed page"
        );
    }

    #[test]
    fn compaction_keeps_spent_usage_and_clears_the_replaced_transcript() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "compact".into(),
                cwd: "/tmp/project".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("m-1".into()),
            })
            .unwrap();
        store
            .add_message(&thread.id, 1, "user", Some("codex"), Some("m-1"), "one")
            .unwrap();
        store
            .add_message(
                &thread.id,
                1,
                "assistant",
                Some("codex"),
                Some("m-1"),
                "answer",
            )
            .unwrap();
        store
            .add_message(&thread.id, 2, "user", Some("codex"), Some("m-1"), "two")
            .unwrap();
        let usage = TurnUsage {
            input_tokens: 10,
            output_tokens: 4,
            cache_read_tokens: 2,
            ..TurnUsage::default()
        };
        store
            .add_usage(&thread.id, 1, ProviderId::Codex, Some("m-1"), &usage)
            .unwrap();
        store
            .add_usage(&thread.id, 2, ProviderId::Codex, Some("m-1"), &usage)
            .unwrap();
        store.enqueue_message(&thread.id, "later").unwrap();
        store
            .upsert_provider_session(
                &thread.id,
                ProviderId::Codex,
                "session-1",
                Some("m-1".into()),
                None,
            )
            .unwrap();
        store
            .add_subagent(
                &thread.id,
                1,
                "codex",
                Some("call-1"),
                "explore",
                None,
                None,
                "completed",
                "now",
                Some("now"),
            )
            .unwrap();

        let turn = store.compact_thread(&thread.id, "summary text").unwrap();
        assert_eq!(turn, 3, "the summary continues the turn sequence");

        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            (messages[0].role.as_str(), messages[0].text.as_str()),
            ("user", "compact")
        );
        assert_eq!(
            (messages[1].role.as_str(), messages[1].text.as_str()),
            ("assistant", "summary text")
        );
        assert!(messages.iter().all(|message| message.turn == 3));

        assert_eq!(
            store.list_usage(Some(&thread.id)).unwrap().len(),
            2,
            "tokens already spent stay in the spend history"
        );
        assert!(store.list_turn_records(&thread.id).unwrap().is_empty());
        assert!(store.list_queued_messages(&thread.id).unwrap().is_empty());
        assert!(store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .is_none());
        assert!(store.list_subagents(&thread.id).unwrap().is_empty());
        assert_eq!(store.next_turn_number(&thread.id).unwrap(), 4);
    }

    #[test]
    fn an_unknown_stored_provider_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let (thread_id, turn) = {
            let store = BatonStore::open(&path).unwrap();
            let thread = store
                .create_thread(NewThread {
                    title: "custom agent".into(),
                    cwd: "/tmp".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            let turn = store
                .submit_turn(&thread.id, ProviderId::Codex, Some("m"), "hi", false)
                .unwrap();
            (thread.id, turn)
        };
        {
            let db = Connection::open(&path).unwrap();
            db.execute(
                "UPDATE threads SET current_provider = 'my-agent' WHERE id = ?1",
                [&thread_id],
            )
            .unwrap();
            db.execute(
                "UPDATE turns SET provider = 'my-agent' WHERE thread_id = ?1",
                [&thread_id],
            )
            .unwrap();
        }

        let store = BatonStore::open(&path).unwrap();
        let thread = store.get_thread(&thread_id).unwrap().unwrap();
        assert_eq!(
            thread.provider_key.as_str(),
            "my-agent",
            "the stored name is kept verbatim"
        );
        assert_eq!(
            thread.current_provider,
            ProviderId::Claude,
            "behavior keeps the built-in fallback until the adapter stage lands"
        );
        let turns = store.list_turn_records(&thread_id).unwrap();
        let row = turns
            .iter()
            .find(|row| row.turn == turn)
            .expect("the turn reads back");
        assert_eq!(row.provider_key.as_str(), "my-agent");
    }

    #[test]
    fn schema_gaps_name_every_missing_column() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE turns (thread_id TEXT, turn INTEGER);")
            .unwrap();
        let gaps = schema_gaps(&db);
        assert!(
            gaps.contains(&"turns.owner_pid".to_string()),
            "the gap list names the owner column: {gaps:?}"
        );
        assert!(
            gaps.contains(&"turns.owner_start".to_string()),
            "the gap list names the start column: {gaps:?}"
        );
        assert!(!schema_is_complete(&db));
    }

    #[test]
    fn a_fresh_store_has_no_schema_gaps() {
        let store = BatonStore::memory().unwrap();
        assert!(schema_gaps(&store.db).is_empty());
        assert!(schema_is_complete(&store.db));
    }

    fn read_schema_seal(db: &Connection) -> Option<(i64, i64)> {
        db.query_row(
            "SELECT seal_version, schema_version FROM schema_seal WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .unwrap()
    }

    fn schema_cookie(db: &Connection) -> i64 {
        db.query_row("PRAGMA schema_version", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_sealed_schema_43_store_gains_the_audit_metadata_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            BatonStore::open(&path).unwrap();
        }
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("ALTER TABLE audit_events DROP COLUMN metadata;")
                .unwrap();
            let cookie = schema_cookie(&db);
            db.execute(
                "UPDATE schema_seal SET seal_version = 43, schema_version = ?1 WHERE singleton = 1",
                params![cookie],
            )
            .unwrap();
            db.pragma_update(None, "user_version", 43).unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(schema_is_sealed(&store.db));
        let event = crate::audit::event_with_result_and_metadata(
            "host_terminal",
            "installation",
            None,
            None,
            crate::audit::AuditAction::SpeechTranscribe,
            &serde_json::json!({ "ok": true }),
            "ok",
            Some(&serde_json::json!({ "backend": "whisper", "bytes": 4, "duration_ms": 2 })),
        )
        .unwrap();
        let row = store.append_audit_event(&event).unwrap();
        assert_eq!(
            row.metadata.as_deref(),
            Some(r#"{"backend":"whisper","bytes":4,"duration_ms":2}"#)
        );
        let listed = store.list_audit_events(10).unwrap();
        assert_eq!(listed[0].id, row.id);
        assert_eq!(listed[0].metadata.as_deref(), row.metadata.as_deref());
    }

    #[test]
    fn a_fresh_store_records_a_schema_seal_for_the_current_cookie() {
        let store = BatonStore::memory().unwrap();
        assert!(schema_is_sealed(&store.db));
        assert_eq!(
            read_schema_seal(&store.db),
            Some((SCHEMA_VERSION, schema_cookie(&store.db)))
        );
    }

    #[test]
    fn ddl_after_the_seal_makes_it_stale_and_the_next_open_reseals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let first_cookie = {
            let store = BatonStore::open(&path).unwrap();
            assert!(schema_is_sealed(&store.db));
            schema_cookie(&store.db)
        };
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE seal_probe (id INTEGER PRIMARY KEY);")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        let cookie = schema_cookie(&store.db);
        assert_ne!(cookie, first_cookie, "the probe DDL bumped the cookie");
        assert!(schema_is_sealed(&store.db));
        assert_eq!(
            read_schema_seal(&store.db),
            Some((SCHEMA_VERSION, cookie)),
            "the stale seal is replaced with the cookie after the probe"
        );
    }

    #[test]
    fn a_sealed_store_still_repairs_a_dropped_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(schema_is_sealed(&store.db));
        }
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("ALTER TABLE turns DROP COLUMN profile;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        let columns: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('turns') WHERE name = 'profile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            columns, 1,
            "the drop bumps the schema cookie, so the stale seal cannot hide it"
        );
        assert!(schema_is_sealed(&store.db));
    }

    #[test]
    fn a_current_version_store_without_a_seal_runs_the_probe_and_seals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            BatonStore::open(&path).unwrap();
        }
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("DROP TABLE schema_seal;").unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert!(schema_is_sealed(&store.db));
        assert_eq!(
            read_schema_seal(&store.db),
            Some((SCHEMA_VERSION, schema_cookie(&store.db)))
        );
    }

    #[test]
    fn a_store_with_an_old_turns_table_gains_the_owner_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let db = Connection::open(&path).unwrap();
            // The shape a store had before the owner columns existed. The
            // version matches the current one, so only the completeness probe
            // can catch it.
            db.execute_batch(
                "CREATE TABLE turns (
                   thread_id TEXT NOT NULL,
                   turn INTEGER NOT NULL,
                   provider TEXT NOT NULL,
                   model TEXT,
                   phase TEXT NOT NULL,
                   error TEXT,
                   provider_turn_id TEXT,
                   started_at TEXT NOT NULL,
                   ended_at TEXT,
                   PRIMARY KEY (thread_id, turn)
                 );",
            )
            .unwrap();
            db.pragma_update(None, "user_version", SCHEMA_VERSION)
                .unwrap();
        }

        let store = BatonStore::open(&path).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "old turns".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let turn = store.submit_turn(&thread.id, ProviderId::Codex, Some("m"), "hi", false);
        assert!(
            turn.is_ok(),
            "a submit must work after the migration: {turn:?}"
        );
        let db = Connection::open(&path).unwrap();
        for column in ["owner_pid", "owner_start"] {
            let found: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('turns') WHERE name = ?",
                    [column],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "the migration adds turns.{column}");
        }
    }

    #[test]
    fn a_version_fifteen_store_gains_notifications() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 15).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        assert!(store.unread_notifications("missing").unwrap().is_empty());
        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'notifications'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "the migration creates the notifications table");
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn notifications_start_unread_and_are_marked_read_per_thread() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "notified".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let other = store
            .create_thread(NewThread {
                title: "other".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_notification(&thread.id, "schedule", "scheduled run started")
            .unwrap();
        store
            .add_notification(&thread.id, "schedule", "second scheduled run")
            .unwrap();
        let unread = store.unread_notifications(&thread.id).unwrap();
        assert_eq!(unread.len(), 2);
        assert_eq!(unread[0].message, "scheduled run started");
        assert_eq!(store.mark_notifications_read(&thread.id).unwrap(), 2);
        assert!(store.unread_notifications(&thread.id).unwrap().is_empty());
        assert!(store.unread_notifications(&other.id).unwrap().is_empty());
    }

    #[test]
    fn a_version_fourteen_store_gains_disabled_skills() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 14).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        assert!(store.disabled_skills("/repo").unwrap().is_empty());
        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'project_disabled_skills'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "the migration creates the disabled-skills table");
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_version_seven_store_gains_idempotent_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 7).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'idempotent_requests'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "the migration creates the idempotent table");
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_version_one_store_gains_the_host_claim_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        assert!(store.get_host_claim().unwrap().is_none());
        let db = Connection::open(&path).unwrap();
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_version_two_store_gains_provider_host_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE provider_processes (
               pid INTEGER PRIMARY KEY,
               provider TEXT NOT NULL,
               port INTEGER,
               command TEXT NOT NULL,
               process_start TEXT,
               cwd TEXT NOT NULL,
               owner_pid INTEGER NOT NULL,
               started_at TEXT NOT NULL
             );
             PRAGMA user_version = 2;",
        )
        .unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        store
            .record_provider_process(&ProviderProcess {
                pid: 42,
                provider: ProviderId::Codex,
                port: None,
                command: "codex app-server",
                process_start: Some("start"),
                cwd: "/work",
                owner_pid: 7,
                owner_start: Some("owner-start"),
                host_id: Some("host-one"),
            })
            .unwrap();
        let row = store.list_provider_processes().unwrap().remove(0);
        assert_eq!(row.owner_start.as_deref(), Some("owner-start"));
        assert_eq!(row.host_id.as_deref(), Some("host-one"));
        let db = Connection::open(&path).unwrap();
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn every_store_mutation_uses_the_write_seam() {
        let source = include_str!("store.rs");
        let direct_execute = ["self.db", ".execute"].concat();
        let direct_tx = ["self.db", ".unchecked_transaction"].concat();
        let raw_tx = ["Transaction::new_unchecked(&self", ".db"].concat();
        assert!(
            !source.contains(&direct_execute),
            "a store write bypassed write_execute"
        );
        assert!(
            !source.contains(&direct_tx),
            "a store write bypassed write()"
        );
        assert_eq!(
            source.matches(&raw_tx).count(),
            3,
            "only write(), claim_host_row, and takeover_host_row may open the raw transaction"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_live_host_claim_fences_out_a_local_writer() {
        use crate::claim::{acquire, ClaimOutcome, SystemProbe};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host_id = uuid::Uuid::new_v4().to_string();
        let host = BatonStore::open_hosted(&path, &host_id).unwrap();
        let local = BatonStore::open(&path).unwrap();
        assert!(matches!(
            acquire(&host, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let error = local
            .create_thread(NewThread {
                title: "local".into(),
                cwd: "/local".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap_err();
        assert!(error.downcast_ref::<NotTheHost>().is_some(), "{error}");
        host.create_thread(NewThread {
            title: "host".into(),
            cwd: "/host".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
        assert!(host.release_host_claim(&host_id).unwrap());
        local
            .create_thread(NewThread {
                title: "local after release".into(),
                cwd: "/local".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_host_store_needs_its_live_claim() {
        use crate::claim::{acquire, ClaimOutcome, SystemProbe};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host_id = uuid::Uuid::new_v4().to_string();
        let host = BatonStore::open_hosted(&path, &host_id).unwrap();
        let error = host
            .create_thread(NewThread {
                title: "before claim".into(),
                cwd: "/host".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<NotTheHost>(),
            Some(NotTheHost {
                owner_pid: None,
                ..
            })
        ));
        assert!(matches!(
            acquire(&host, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        assert!(host.release_host_claim(&host_id).unwrap());
        let error = host
            .create_thread(NewThread {
                title: "after release".into(),
                cwd: "/host".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap_err();
        assert!(error.downcast_ref::<NotTheHost>().is_some(), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_store_cannot_release_a_live_host_claim() {
        use crate::claim::{acquire, ClaimOutcome, SystemProbe};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host_id = uuid::Uuid::new_v4().to_string();
        let host = BatonStore::open_hosted(&path, &host_id).unwrap();
        let local = BatonStore::open(&path).unwrap();
        assert!(matches!(
            acquire(&host, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let error = local.release_host_claim(&host_id).unwrap_err();
        assert!(error.downcast_ref::<NotTheHost>().is_some(), "{error}");
        assert!(host.get_host_claim().unwrap().is_some());
    }

    #[test]
    fn a_current_version_store_repairs_a_missing_added_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "DROP TABLE provider_sessions;
             CREATE TABLE provider_sessions (
               thread_id TEXT,
               provider TEXT,
               native_session_id TEXT,
               model TEXT,
               rollout_path TEXT,
               updated_at TEXT,
               covered_turn INTEGER NOT NULL DEFAULT 0
             );
             PRAGMA user_version = 14;",
        )
        .unwrap();
        drop(db);
        let store = BatonStore::open(&path).unwrap();
        let columns: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('provider_sessions') WHERE name = 'profile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1, "the full path adds the missing column");
    }

    #[test]
    fn a_version_34_store_gains_the_codex_binding_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "DROP TABLE provider_sessions;
             CREATE TABLE provider_sessions (
               thread_id TEXT,
               provider TEXT,
               native_session_id TEXT,
               model TEXT,
               rollout_path TEXT,
               updated_at TEXT,
               covered_turn INTEGER NOT NULL DEFAULT 0,
               profile TEXT,
               PRIMARY KEY (thread_id, provider)
             );
             DROP TABLE profile_cooldowns;
             CREATE TABLE profile_cooldowns (
               provider TEXT,
               profile TEXT,
               until TEXT,
               updated_at TEXT,
               PRIMARY KEY (provider, profile)
             );
             DROP TABLE profile_sign_outs;
             CREATE TABLE profile_sign_outs (
               provider TEXT,
               profile TEXT,
               signed_out_at TEXT,
               PRIMARY KEY (provider, profile)
             );
             DROP TABLE provider_rate_limits;
             CREATE TABLE provider_rate_limits (
               provider TEXT PRIMARY KEY,
               info TEXT NOT NULL,
               updated_at TEXT NOT NULL
             );
             PRAGMA user_version = 34;",
        )
        .unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        for (table, column) in [
            ("provider_sessions", "codex_profile"),
            ("provider_sessions", "codex_profile_digest"),
            ("profile_cooldowns", "codex_profile_digest"),
            ("profile_sign_outs", "codex_profile_digest"),
            ("provider_rate_limits", "codex_profile_digest"),
            ("provider_rate_limits", "profile"),
            ("threads", "model_explicit"),
        ] {
            let found: i64 = store
                .db
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info(?) WHERE name = ?",
                    params![table, column],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "{table}.{column} is added on reopen");
        }
        let thread = store
            .create_thread(NewThread {
                title: "upgrade".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .upsert_provider_session_with_binding(
                &thread.id,
                ProviderId::Codex,
                "native",
                None,
                None,
                None,
                Some("litellm-ergo"),
                Some("b90a7eabd017798e"),
            )
            .unwrap();
        let row = store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(row.codex_profile.as_deref(), Some("litellm-ergo"));
        assert_eq!(
            row.codex_profile_digest.as_deref(),
            Some("b90a7eabd017798e")
        );
    }

    #[test]
    fn set_thread_provider_keep_model_preserves_the_model_and_its_provenance() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "keep".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        // A legacy row carries a stored model with inherited provenance.
        store
            .db
            .execute(
                "UPDATE threads SET current_model = 'legacy', model_explicit = 0 WHERE id = ?",
                params![thread.id],
            )
            .unwrap();
        store
            .set_thread_provider_keep_model(&thread.id, ProviderId::Claude)
            .unwrap();
        let row = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(row.current_provider, ProviderId::Claude);
        assert_eq!(row.current_model.as_deref(), Some("legacy"));
        assert!(
            !row.model_explicit,
            "keeping the model keeps its inherited provenance"
        );

        store
            .set_thread_provider(&thread.id, ProviderId::Codex, Some("explicit".into()))
            .unwrap();
        store
            .set_thread_provider_keep_model(&thread.id, ProviderId::Claude)
            .unwrap();
        let row = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(row.current_model.as_deref(), Some("explicit"));
        assert!(row.model_explicit, "an explicit model stays explicit");
    }

    #[test]
    fn apply_thread_switch_writes_the_thread_and_profile_pin_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "switch".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_session_mode(&thread.id, SessionMode::Orchestrate)
            .unwrap();
        store
            .apply_thread_switch(
                &thread.id,
                ProviderId::Codex,
                "work",
                "gpt-6.4",
                Some("high"),
            )
            .unwrap();
        let row = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(row.current_provider, ProviderId::Codex);
        assert_eq!(row.current_model.as_deref(), Some("gpt-6.4"));
        assert!(row.model_explicit);
        assert_eq!(row.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(row.session_mode, SessionMode::Single);
        assert_eq!(
            store
                .get_thread_profile(&thread.id, ProviderId::Codex)
                .unwrap()
                .as_deref(),
            Some("work")
        );
    }

    #[test]
    fn apply_thread_switch_rolls_back_when_the_pin_write_fails() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "rollback".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_session_mode(&thread.id, SessionMode::Orchestrate)
            .unwrap();
        store
            .db
            .execute(
                "CREATE TRIGGER reject_profile_pin BEFORE INSERT ON thread_profiles BEGIN SELECT RAISE(ABORT, 'pin failed'); END",
                [],
            )
            .unwrap();
        assert!(store
            .apply_thread_switch(
                &thread.id,
                ProviderId::Codex,
                "work",
                "gpt-6.4",
                Some("high"),
            )
            .is_err());
        let row = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(row.current_provider, ProviderId::Claude);
        assert_eq!(row.current_model, None);
        assert_eq!(row.reasoning_effort, None);
        assert_eq!(row.session_mode, SessionMode::Orchestrate);
        assert_eq!(
            store
                .get_thread_profile(&thread.id, ProviderId::Codex)
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_current_version_store_repairs_a_missing_turn_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("ALTER TABLE turns DROP COLUMN profile;")
            .unwrap();
        drop(db);
        let store = BatonStore::open(&path).unwrap();
        let columns: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('turns') WHERE name = 'profile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            columns, 1,
            "the completeness probe adds the missing profile"
        );
    }

    #[test]
    fn a_current_version_store_repairs_a_missing_subagent_effort() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("ALTER TABLE subagents DROP COLUMN effort;")
            .unwrap();
        drop(db);
        let store = BatonStore::open(&path).unwrap();
        let columns: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('subagents') WHERE name = 'effort'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            columns, 1,
            "the completeness probe adds the missing subagent effort"
        );
    }

    #[test]
    fn a_current_version_store_repairs_a_missing_thread_role() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("ALTER TABLE threads DROP COLUMN role;")
            .unwrap();
        drop(db);
        let store = BatonStore::open(&path).unwrap();
        let columns: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('threads') WHERE name = 'role'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1, "the completeness probe adds the missing role");
    }

    #[test]
    fn project_terminal_trust_is_separate_from_setup_trust() {
        let store = BatonStore::memory().unwrap();
        let event = crate::audit::event(
            crate::audit::TUI_ACTOR,
            "installation",
            Some("/repo"),
            None,
            crate::audit::AuditAction::ProjectTerminalTrust,
            &serde_json::json!({ "config_sha256": "abc" }),
        )
        .unwrap();
        let (changed, written) = store
            .set_project_terminal_trust("/repo", Some("abc"), &now_iso(), &event)
            .unwrap();
        assert!(changed);
        assert_eq!(written.action, "project.terminal_trust");
        assert_eq!(
            store
                .project_terminal_trust_digest("/repo")
                .unwrap()
                .as_deref(),
            Some("abc")
        );
        assert_eq!(store.project_trust_digest("/repo").unwrap(), None);
        let (changed, _) = store
            .set_project_terminal_trust("/repo", None, &now_iso(), &event)
            .unwrap();
        assert!(changed);
        assert_eq!(store.project_terminal_trust_digest("/repo").unwrap(), None);
    }

    #[test]
    fn untrusting_a_project_revokes_terminal_trust() {
        let store = BatonStore::memory().unwrap();
        let trust = crate::audit::event(
            crate::audit::TUI_ACTOR,
            "installation",
            Some("/repo"),
            None,
            crate::audit::AuditAction::ProjectTrust,
            &serde_json::json!({ "config_sha256": "abc" }),
        )
        .unwrap();
        store
            .set_project_trust("/repo", Some("abc"), &now_iso(), &trust)
            .unwrap();
        let terminal = crate::audit::event(
            crate::audit::TUI_ACTOR,
            "installation",
            Some("/repo"),
            None,
            crate::audit::AuditAction::ProjectTerminalTrust,
            &serde_json::json!({ "config_sha256": "abc" }),
        )
        .unwrap();
        store
            .set_project_terminal_trust("/repo", Some("abc"), &now_iso(), &terminal)
            .unwrap();
        let untrust = crate::audit::event(
            crate::audit::TUI_ACTOR,
            "installation",
            Some("/repo"),
            None,
            crate::audit::AuditAction::ProjectUntrust,
            &serde_json::json!({}),
        )
        .unwrap();
        assert!(
            store
                .set_project_trust("/repo", None, &now_iso(), &untrust)
                .unwrap()
                .0
        );
        assert_eq!(store.project_trust_digest("/repo").unwrap(), None);
        assert_eq!(store.project_terminal_trust_digest("/repo").unwrap(), None);
        let actions: Vec<String> = store
            .list_audit_events(10)
            .unwrap()
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert!(
            actions.contains(&"project.untrust".to_string()),
            "{actions:?}"
        );
        assert!(
            actions.contains(&"project.terminal_untrust".to_string()),
            "{actions:?}"
        );
    }

    #[test]
    fn project_trust_upserts_clears_and_writes_one_audit_row() {
        let store = BatonStore::memory().unwrap();
        let event = |action| {
            crate::audit::event(
                crate::audit::LOCAL_CLI_ACTOR,
                "test",
                Some("/repo"),
                None,
                action,
                &serde_json::json!({"config_sha256": "abc"}),
            )
            .unwrap()
        };

        let (changed, row) = store
            .set_project_trust(
                "/repo",
                Some("abc"),
                "2026-01-01T00:00:00.000Z",
                &event(crate::audit::AuditAction::ProjectTrust),
            )
            .unwrap();
        assert!(changed);
        assert_eq!(row.action, "project.trust");
        assert_eq!(
            store.project_trust_digest("/repo").unwrap().as_deref(),
            Some("abc")
        );

        let (changed, _) = store
            .set_project_trust(
                "/repo",
                Some("def"),
                "2026-01-02T00:00:00.000Z",
                &event(crate::audit::AuditAction::ProjectTrust),
            )
            .unwrap();
        assert!(changed);
        assert_eq!(
            store.project_trust_digest("/repo").unwrap().as_deref(),
            Some("def")
        );

        let (changed, row) = store
            .set_project_trust(
                "/repo",
                None,
                "2026-01-03T00:00:00.000Z",
                &event(crate::audit::AuditAction::ProjectUntrust),
            )
            .unwrap();
        assert!(changed);
        assert_eq!(row.action, "project.untrust");
        assert_eq!(store.project_trust_digest("/repo").unwrap(), None);
        assert_eq!(
            store
                .list_audit_events(10)
                .unwrap()
                .iter()
                .filter(|event| event.action.starts_with("project."))
                .count(),
            3
        );
    }

    fn trust_event(action: crate::audit::AuditAction) -> NewAuditEvent {
        crate::audit::event(
            crate::audit::LOCAL_CLI_ACTOR,
            "test",
            Some("/repo"),
            None,
            action,
            &serde_json::json!({"config_sha256": "abc"}),
        )
        .unwrap()
    }

    const QUEUED_AT: &str = "2026-01-01T00:00:00.000Z";

    fn queue_request(store: &BatonStore, grant: &str) -> (TrustRequestRow, bool) {
        store
            .queue_trust_request("/repo", "abc", grant, "client", QUEUED_AT)
            .unwrap()
    }

    #[test]
    fn queueing_a_trust_request_is_idempotent() {
        let store = BatonStore::memory().unwrap();
        let (first, created) = queue_request(&store, "grant-1");
        assert!(created);
        assert_eq!(first.status, "pending");
        let retry_at = "2026-01-01T00:00:05.000Z";
        let (again, created) = store
            .queue_trust_request("/repo", "abc", "grant-1", "client", retry_at)
            .unwrap();
        assert!(!created);
        assert_eq!(again.id, first.id);
        let (other, created) = queue_request(&store, "grant-2");
        assert!(created);
        assert_ne!(other.id, first.id);
        assert_eq!(store.pending_trust_requests().unwrap().len(), 2);
    }

    #[test]
    fn approving_a_trust_request_writes_trust_and_audit() {
        let store = BatonStore::memory().unwrap();
        let (request, _) = queue_request(&store, "grant-1");
        let (decided, audit) = store
            .decide_trust_request(
                request.id,
                true,
                Some("abc"),
                "tui",
                "2026-01-01T00:01:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrust),
            )
            .unwrap();
        assert_eq!(decided.status, "approved");
        assert_eq!(decided.decided_by.as_deref(), Some("tui"));
        assert_eq!(audit.action, "project.trust");
        assert_eq!(
            store.project_trust_digest("/repo").unwrap().as_deref(),
            Some("abc")
        );
        assert!(store.pending_trust_requests().unwrap().is_empty());
    }

    #[test]
    fn denying_a_trust_request_never_trusts() {
        let store = BatonStore::memory().unwrap();
        let (request, _) = queue_request(&store, "grant-1");
        let (decided, audit) = store
            .decide_trust_request(
                request.id,
                false,
                None,
                "tui",
                "2026-01-01T00:01:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrustDenied),
            )
            .unwrap();
        assert_eq!(decided.status, "denied");
        assert_eq!(audit.action, "project.trust_denied");
        assert_eq!(store.project_trust_digest("/repo").unwrap(), None);
    }

    #[test]
    fn a_stale_approval_is_refused() {
        let store = BatonStore::memory().unwrap();
        let (request, _) = queue_request(&store, "grant-1");
        let error = store
            .decide_trust_request(
                request.id,
                true,
                Some("def"),
                "tui",
                "2026-01-01T00:01:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrust),
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("changed since trust request"), "{error}");
        assert_eq!(store.trust_request(request.id).unwrap().status, "pending");
        assert_eq!(store.project_trust_digest("/repo").unwrap(), None);
    }

    #[test]
    fn a_request_with_a_changed_config_can_still_be_denied() {
        let store = BatonStore::memory().unwrap();
        let (request, _) = queue_request(&store, "grant-1");
        assert!(store
            .decide_trust_request(
                request.id,
                true,
                Some("def"),
                "tui",
                "2026-01-01T00:01:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrust),
            )
            .is_err());
        let (decided, _) = store
            .decide_trust_request(
                request.id,
                false,
                None,
                "tui",
                "2026-01-01T00:02:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrustDenied),
            )
            .unwrap();
        assert_eq!(decided.status, "denied");
        assert_eq!(store.project_trust_digest("/repo").unwrap(), None);
    }

    #[test]
    fn a_decided_trust_request_cannot_be_decided_again() {
        let store = BatonStore::memory().unwrap();
        let (request, _) = queue_request(&store, "grant-1");
        store
            .decide_trust_request(
                request.id,
                true,
                Some("abc"),
                "tui",
                "2026-01-01T00:01:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrust),
            )
            .unwrap();
        let error = store
            .decide_trust_request(
                request.id,
                false,
                None,
                "tui",
                "2026-01-01T00:02:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrustDenied),
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("already approved"), "{error}");
    }

    #[test]
    fn a_decision_with_the_wrong_audit_action_is_refused() {
        let store = BatonStore::memory().unwrap();
        let (request, _) = queue_request(&store, "grant-1");
        let error = store
            .decide_trust_request(
                request.id,
                true,
                Some("abc"),
                "tui",
                "2026-01-01T00:01:00.000Z",
                &trust_event(crate::audit::AuditAction::ProjectTrustDenied),
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("does not match the trust decision"),
            "{error}"
        );
        assert_eq!(store.trust_request(request.id).unwrap().status, "pending");
    }

    #[test]
    fn a_schema_31_store_gains_the_trust_requests_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(store.pending_trust_requests().unwrap().is_empty());
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE trust_requests; PRAGMA user_version = 31;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert!(store.pending_trust_requests().unwrap().is_empty());
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn remove_project_is_idempotent_and_leaves_threads_alone() {
        let store = BatonStore::memory().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().to_string_lossy().to_string();
        store
            .upsert_project(&root, "project", "2026-01-01T00:00:00.000Z")
            .unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "kept".to_string(),
                cwd: root.clone(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();

        assert!(store.remove_project(&root).unwrap());
        assert!(!store.remove_project(&root).unwrap());
        assert!(store.list_projects().unwrap().is_empty());
        assert!(store.get_thread(&thread.id).unwrap().is_some());
    }

    #[test]
    fn registered_projects_upsert_and_list_by_recent_open() {
        let store = BatonStore::memory().unwrap();
        assert!(store
            .upsert_project("/repo/a", "a", "2026-01-01T00:00:00Z")
            .unwrap());
        assert!(!store
            .upsert_project("/repo/a", "a", "2026-01-02T00:00:00Z")
            .unwrap());
        assert!(store
            .upsert_project("/repo/b", "b", "2026-01-03T00:00:00Z")
            .unwrap());

        let rows = store.list_projects().unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].root, "/repo/b");
        assert_eq!(rows[1].root, "/repo/a");
        assert_eq!(rows[1].added_at, "2026-01-01T00:00:00Z");
        assert_eq!(rows[1].last_opened_at, "2026-01-02T00:00:00Z");
    }

    #[test]
    fn thread_project_root_is_stored_and_backfilled() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "project root".to_string(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        assert_eq!(
            thread.project_root.as_deref(),
            Some(work.path().to_string_lossy().as_ref())
        );

        store
            .set_thread_project_root(&thread.id, "/new/project/root")
            .unwrap();
        assert_eq!(
            store
                .get_thread(&thread.id)
                .unwrap()
                .unwrap()
                .project_root
                .as_deref(),
            Some("/new/project/root")
        );

        {
            let db = Connection::open(&path).unwrap();
            db.execute(
                "UPDATE threads SET project_root = NULL WHERE id = ?",
                params![thread.id],
            )
            .unwrap();
            db.pragma_update(None, "user_version", 11).unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        let reloaded = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(
            reloaded.project_root.as_deref(),
            Some(work.path().to_string_lossy().as_ref()),
            "the migration path fills a missing project root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_client_open_refuses_a_live_host_without_running_ddl() {
        use crate::claim::{acquire, ClaimOutcome, SystemProbe};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host_id = uuid::Uuid::new_v4().to_string();
        let host = BatonStore::open_hosted(&path, &host_id).unwrap();
        assert!(matches!(
            acquire(&host, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let db = Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE provider_processes").unwrap();
        drop(db);

        let error = match BatonStore::open_client(&path, None) {
            Ok(_) => panic!("a live host must refuse a plain client"),
            Err(error) => error,
        };
        let refusal = error
            .downcast_ref::<ClientRefusal>()
            .unwrap_or_else(|| panic!("expected ClientRefusal, got {error}"));
        assert_eq!(refusal.owner_pid, std::process::id());
        assert_eq!(refusal.exit_code(), 4);
        let message = refusal.to_string();
        assert!(message.contains("owns this store"), "{message}");
        assert!(message.contains("baton host takeover --pid"), "{message}");

        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'provider_processes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 0, "a refused client must not run schema DDL");
        drop(db);

        assert!(host.release_host_claim(&host_id).unwrap());
        let client = BatonStore::open_client(&path, None).unwrap();
        client
            .create_thread(NewThread {
                title: "after release".into(),
                cwd: "/client".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'provider_processes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "the writable client restores the schema");
    }

    #[cfg(unix)]
    #[test]
    fn takeover_settlement_ends_open_turns_and_running_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "taken over".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(
                &thread.id,
                ProviderId::Codex,
                Some("model"),
                "open work",
                false,
            )
            .unwrap();
        let owner_pid = std::process::id();
        let owner_start = crate::process::process_start(owner_pid);
        store
            .create_orchestration_run_owned(
                &NewOrchestrationRun::new(
                    "run",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                Some(owner_pid),
                owner_start.as_deref(),
            )
            .unwrap();

        let settlement = store
            .settle_open_work_after_takeover("host pid 42 was taken over")
            .unwrap();
        assert_eq!(settlement.turns, 1);
        assert_eq!(settlement.runs, 1);
        let turn = store.get_turn_record(&thread.id, 1).unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Unverified);
        assert!(turn.error.as_deref().unwrap_or("").contains("taken over"));
        let run = store
            .list_orchestration_runs(1)
            .unwrap()
            .into_iter()
            .next()
            .expect("run");
        assert_ne!(run.status, "running");
        assert!(run.finished_at.is_some());
    }

    fn add_run(store: &BatonStore, id: &str, owner: Option<u32>) {
        let owner_start = owner.and_then(crate::process::process_start);
        store
            .create_orchestration_run_owned(
                &NewOrchestrationRun::new(
                    id,
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                owner,
                owner_start.as_deref(),
            )
            .unwrap();
    }

    fn add_run_task(
        store: &BatonStore,
        run_id: &str,
        id: &str,
        status: &str,
        thread_id: Option<&str>,
    ) {
        let now = now_iso();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id,
                run_id,
                position: 1,
                title: id,
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "prompt",
                worktree_path: None,
                branch: None,
                commit_sha: None,
                thread_id,
                status,
                text: None,
                error: None,
                created_at: &now,
                finished_at: None,
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
    }

    fn run_row(store: &BatonStore, id: &str) -> OrchestrationRunRow {
        store
            .find_orchestration_runs(id)
            .unwrap()
            .into_iter()
            .find(|run| run.id == id)
            .unwrap()
    }

    #[test]
    fn a_run_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let mut invalid = sample_audit_event("orchestration.start");
        invalid.payload_digest = "short".into();
        assert!(store
            .create_orchestration_run_owned_with_audit(
                &NewOrchestrationRun::new(
                    "run-audit",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                None,
                None,
                &invalid,
            )
            .is_err());
        assert!(store
            .find_orchestration_runs("run-audit")
            .unwrap()
            .is_empty());
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let mut event = sample_audit_event("orchestration.start");
        event.target = Some("run-audit".into());
        let wrote = store
            .create_orchestration_run_owned_with_audit(
                &NewOrchestrationRun::new(
                    "run-audit",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                None,
                None,
                &event,
            )
            .unwrap();
        assert_eq!(wrote.action, "orchestration.start");
        assert_eq!(wrote.target.as_deref(), Some("run-audit"));
        assert_eq!(store.find_orchestration_runs("run-audit").unwrap().len(), 1);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_normal_completion_and_its_settle_audit_commit_together() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-finish", None);
        add_run_task(&store, "run-finish", "task-finish", "completed", None);
        let mut invalid = sample_audit_event("orchestration.settle");
        invalid.payload_digest = "short".into();
        assert!(store
            .finish_orchestration_run_with_audit("run-finish", RunVerdict::Completed, &invalid)
            .is_err());
        assert_eq!(run_row(&store, "run-finish").status, "running");
        assert_eq!(
            store.list_orchestration_tasks("run-finish").unwrap()[0].status,
            "completed"
        );
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let mut event = sample_audit_event("orchestration.settle");
        event.target = Some("run-finish".into());
        event.payload_digest = "b".repeat(64);
        let wrote = store
            .finish_orchestration_run_with_audit("run-finish", RunVerdict::Completed, &event)
            .unwrap();
        assert_eq!(wrote.action, "orchestration.settle");
        assert_eq!(wrote.target.as_deref(), Some("run-finish"));
        assert_eq!(
            store.list_orchestration_tasks("run-finish").unwrap()[0].status,
            "completed"
        );
        assert_eq!(run_row(&store, "run-finish").status, "completed");
        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "orchestration.settle");
        assert_eq!(events[0].target.as_deref(), Some("run-finish"));
        assert_eq!(events[0].payload_digest, event.payload_digest);
    }

    #[test]
    fn a_normal_completion_refuses_open_tasks_or_turns() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-open", None);
        let thread = store
            .create_thread(NewThread {
                title: "worker".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, Some("model"), "open", false)
            .unwrap();
        add_run_task(&store, "run-open", "task-done", "completed", None);
        add_run_task(&store, "run-open", "task-open", "running", Some(&thread.id));
        let mut event = sample_audit_event("orchestration.settle");
        event.target = Some("run-open".into());

        let error = store
            .finish_orchestration_run_with_audit("run-open", RunVerdict::Completed, &event)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot settle run run-open as completed with 1 open task(s)"
        );
        assert_eq!(run_row(&store, "run-open").status, "running");

        store
            .update_orchestration_task_success("task-open", None, None, false)
            .unwrap();
        let error = store
            .finish_orchestration_run_with_audit("run-open", RunVerdict::Completed, &event)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot settle run run-open as completed with 1 open turn(s)"
        );
        assert_eq!(run_row(&store, "run-open").status, "running");
        assert!(store.list_audit_events(10).unwrap().is_empty());
    }

    #[test]
    fn a_normal_completion_cannot_overwrite_an_operator_settlement() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-op", None);
        add_run_task(&store, "run-op", "task-op", "queued", None);
        let mut settle = sample_audit_event("orchestration.settle");
        settle.target = Some("run-op".into());
        store
            .settle_orchestration_run_with_audit("run-op", RunVerdict::Cancelled, false, &settle)
            .unwrap();

        let mut completed = sample_audit_event("orchestration.settle");
        completed.target = Some("run-op".into());
        completed.payload_digest = "b".repeat(64);
        let error = store
            .finish_orchestration_run_with_audit("run-op", RunVerdict::Completed, &completed)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "orchestration run is already settled: run-op"
        );
        assert_eq!(run_row(&store, "run-op").status, "cancelled");
        let tasks = store.list_orchestration_tasks("run-op").unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, "cancelled");
        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events
                .iter()
                .filter(|event| event.action == "orchestration.settle")
                .count(),
            1
        );
    }

    #[test]
    fn a_normal_completion_replaces_an_unaudited_refresh_status() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-refresh", None);
        add_run_task(&store, "run-refresh", "task-refresh", "completed", None);
        store
            .refresh_orchestration_run_status("run-refresh")
            .unwrap();
        let refreshed = run_row(&store, "run-refresh");
        assert_eq!(refreshed.status, "completed");
        assert!(refreshed.finished_at.is_some());

        let mut event = sample_audit_event("orchestration.settle");
        event.target = Some("run-refresh".into());
        event.payload_digest = "c".repeat(64);
        let wrote = store
            .finish_orchestration_run_with_audit("run-refresh", RunVerdict::Completed, &event)
            .unwrap();
        assert_eq!(wrote.action, "orchestration.settle");
        assert_eq!(wrote.target.as_deref(), Some("run-refresh"));
        assert_eq!(run_row(&store, "run-refresh").status, "completed");

        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "orchestration.settle");
        assert_eq!(events[0].target.as_deref(), Some("run-refresh"));
        assert_eq!(events[0].payload_digest, event.payload_digest);
    }

    #[test]
    fn a_settlement_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-settle", None);
        add_run_task(&store, "run-settle", "queued", "queued", None);
        let mut invalid = sample_audit_event("orchestration.settle");
        invalid.payload_digest = "short".into();
        assert!(store
            .settle_orchestration_run_with_audit(
                "run-settle",
                RunVerdict::Cancelled,
                false,
                &invalid,
            )
            .is_err());
        assert_eq!(run_row(&store, "run-settle").status, "running");
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let mut event = sample_audit_event("orchestration.settle");
        event.target = Some("run-settle".into());
        let settlement = store
            .settle_orchestration_run_with_audit("run-settle", RunVerdict::Cancelled, false, &event)
            .unwrap();
        assert_eq!(settlement.tasks, 1);
        let run = run_row(&store, "run-settle");
        assert_eq!(run.status, "cancelled");
        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "orchestration.settle");
        assert_eq!(events[0].target.as_deref(), Some("run-settle"));
    }

    #[test]
    fn interrupted_thread_is_found_by_cwd_and_skips_a_claimed_turn() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "interrupted".into(),
                cwd: "/work/project".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "prompt")
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        store
            .finish_turn_record(
                &thread.id,
                1,
                TurnPhase::Unverified,
                Some("baton exited before the turn settled"),
            )
            .unwrap();
        let found = store
            .interrupted_thread_for_cwd("/work/project")
            .unwrap()
            .expect("the interrupted thread");
        assert_eq!(found.id, thread.id);
        store.claim_auto_continuation(&thread.id, 1).unwrap();
        assert!(store
            .interrupted_thread_for_cwd("/work/project")
            .unwrap()
            .is_none());
    }

    #[test]
    fn auto_continuation_is_claimed_once_per_turn() {
        let store = BatonStore::memory().unwrap();
        assert!(store.claim_auto_continuation("thread-1", 2).unwrap());
        assert!(store.auto_continuation_claimed("thread-1", 2).unwrap());
        assert!(!store.claim_auto_continuation("thread-1", 2).unwrap());
        assert!(!store.auto_continuation_claimed("thread-1", 3).unwrap());
    }

    #[test]
    fn settle_completed_refuses_open_or_unfinished_work() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-a", None);
        add_run_task(&store, "run-a", "t1", "completed", None);
        add_run_task(&store, "run-a", "t2", "failed", None);
        let error = store
            .settle_orchestration_run("run-a", RunVerdict::Completed, false)
            .unwrap_err();
        assert!(
            error.to_string().contains("1 of 2 task(s) completed"),
            "{error}"
        );
        assert_eq!(run_row(&store, "run-a").status, "running");

        store
            .update_orchestration_task_success("t2", None, None, false)
            .unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "worker".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, Some("model"), "open", false)
            .unwrap();
        add_run_task(&store, "run-a", "t3", "running", Some(&thread.id));
        let error = store
            .settle_orchestration_run("run-a", RunVerdict::Completed, false)
            .unwrap_err();
        assert!(error.to_string().contains("open task(s)"), "{error}");
        store
            .update_orchestration_task_success("t3", None, None, false)
            .unwrap();
        let error = store
            .settle_orchestration_run("run-a", RunVerdict::Completed, false)
            .unwrap_err();
        assert!(error.to_string().contains("open turn(s)"), "{error}");
        assert_eq!(run_row(&store, "run-a").status, "running");

        store
            .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
            .unwrap();
        let settlement = store
            .settle_orchestration_run("run-a", RunVerdict::Completed, false)
            .unwrap();
        assert_eq!(settlement, RunSettlement { tasks: 0, turns: 0 });
        let run = run_row(&store, "run-a");
        assert_eq!(run.status, "completed");
        assert!(run.finished_at.is_some());
        let turn = store.get_turn_record(&thread.id, 1).unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Completed);
    }

    #[test]
    fn settle_completed_refuses_a_run_without_tasks() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-empty", None);
        let error = store
            .settle_orchestration_run("run-empty", RunVerdict::Completed, false)
            .unwrap_err();
        assert!(
            error.to_string().contains("because it has no tasks"),
            "{error}"
        );
        assert_eq!(run_row(&store, "run-empty").status, "running");
    }

    #[test]
    fn settle_completed_allows_a_reply_only_run() {
        let store = BatonStore::memory().unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-reply",
                "goal",
                ProviderId::Codex,
                "model",
                Some("4"),
                r#"{"reply":"4"}"#,
                false,
            ))
            .unwrap();
        let settlement = store
            .settle_orchestration_run("run-reply", RunVerdict::Completed, false)
            .unwrap();
        assert_eq!(settlement, RunSettlement { tasks: 0, turns: 0 });
        assert_eq!(run_row(&store, "run-reply").status, "completed");
    }

    #[test]
    fn settle_cancelled_closes_tasks_and_turns_together() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-b", None);
        let thread = store
            .create_thread(NewThread {
                title: "worker".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, Some("model"), "open", false)
            .unwrap();
        add_run_task(&store, "run-b", "queued", "queued", None);
        add_run_task(&store, "run-b", "running", "running", Some(&thread.id));
        let settlement = store
            .settle_orchestration_run("run-b", RunVerdict::Cancelled, false)
            .unwrap();
        assert_eq!(settlement, RunSettlement { tasks: 2, turns: 1 });
        let tasks = store.list_orchestration_tasks("run-b").unwrap();
        assert!(tasks.iter().all(|task| task.status == "cancelled"));
        assert!(tasks.iter().all(|task| task.finished_at.is_some()));
        assert!(tasks
            .iter()
            .all(|task| task.error.as_deref().unwrap_or("").contains("cancelled")));
        let turn = store.get_turn_record(&thread.id, 1).unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Unverified);
        assert!(turn.error.as_deref().unwrap_or("").contains("cancelled"));
        let run = run_row(&store, "run-b");
        assert_eq!(run.status, "cancelled");
        assert!(run.finished_at.is_some());
    }

    #[test]
    fn settle_terminal_verdicts_mark_open_tasks_failed() {
        for (run_id, verdict, expected) in [
            ("run-p", RunVerdict::Partial, "partial"),
            ("run-f", RunVerdict::Failed, "failed"),
            ("run-r", RunVerdict::NeedsReview, "needs_review"),
            ("run-i", RunVerdict::NeedsInput, "needs_input"),
        ] {
            let store = BatonStore::memory().unwrap();
            add_run(&store, run_id, None);
            add_run_task(&store, run_id, "open", "queued", None);
            let settlement = store
                .settle_orchestration_run(run_id, verdict, false)
                .unwrap();
            assert_eq!(settlement.tasks, 1);
            let tasks = store.list_orchestration_tasks(run_id).unwrap();
            assert_eq!(tasks[0].status, "failed");
            assert!(tasks[0].error.as_deref().unwrap_or("").contains(expected));
            assert_eq!(run_row(&store, run_id).status, expected);
        }
    }

    #[test]
    fn cancel_host_work_settles_only_the_named_owner() {
        let store = BatonStore::memory().unwrap();
        let host_pid = 4_000_001;
        let host_start = "host-start";
        let other_pid = 4_000_002;
        let host_thread = store
            .create_thread(NewThread {
                title: "host".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&host_thread.id, ProviderId::Codex, None, "host", false)
            .unwrap();
        let other_thread = store
            .create_thread(NewThread {
                title: "other".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&other_thread.id, ProviderId::Codex, None, "other", false)
            .unwrap();
        store
            .write_execute(
                "UPDATE turns SET owner_pid = ?, owner_start = ? WHERE thread_id = ?",
                params![host_pid, host_start, host_thread.id],
            )
            .unwrap();
        store
            .write_execute(
                "UPDATE turns SET owner_pid = ?, owner_start = NULL WHERE thread_id = ?",
                params![other_pid, other_thread.id],
            )
            .unwrap();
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
                Some(host_pid),
                Some(host_start),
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
                thread_id: Some(&host_thread.id),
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
        store
            .create_orchestration_run_owned(
                &NewOrchestrationRun::new(
                    "run-other",
                    "other goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                ),
                Some(other_pid),
                None,
            )
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-other",
                run_id: "run-other",
                position: 1,
                title: "other task",
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "do other",
                worktree_path: None,
                branch: None,
                commit_sha: None,
                thread_id: None,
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

        let settlement = store
            .cancel_host_work(host_pid, Some(host_start), "host shut down")
            .unwrap();
        assert_eq!(
            settlement,
            HostWorkSettlement {
                turns: 1,
                tasks: 1,
                runs: vec!["run-host".to_string()],
            }
        );
        let host_turn = store.get_turn_record(&host_thread.id, 1).unwrap().unwrap();
        assert_eq!(host_turn.phase, TurnPhase::Unverified);
        assert_eq!(host_turn.error.as_deref(), Some("host shut down"));
        let other_turn = store.get_turn_record(&other_thread.id, 1).unwrap().unwrap();
        assert_eq!(
            other_turn.phase,
            TurnPhase::Running,
            "another owner's turn is untouched"
        );
        let host_task = store.list_orchestration_tasks("run-host").unwrap();
        assert_eq!(host_task[0].status, "cancelled");
        assert_eq!(host_task[0].error.as_deref(), Some("host shut down"));
        assert_eq!(
            host_task[0].worktree_path.as_deref(),
            Some("/tmp/host-worktree")
        );
        assert_eq!(run_row(&store, "run-host").status, "cancelled");
        let other_task = store.list_orchestration_tasks("run-other").unwrap();
        assert_eq!(other_task[0].status, "queued");
        assert_eq!(
            run_row(&store, "run-other").status,
            "running",
            "another owner's run is untouched"
        );
    }

    #[test]
    fn settle_refuses_a_missing_or_terminal_run() {
        let store = BatonStore::memory().unwrap();
        let error = store
            .settle_orchestration_run("missing", RunVerdict::Failed, false)
            .unwrap_err();
        assert!(
            error.to_string().contains("no orchestration run matches"),
            "{error}"
        );
        add_run(&store, "run-t", None);
        store
            .finish_orchestration_run("run-t", "completed")
            .unwrap();
        let error = store
            .settle_orchestration_run("run-t", RunVerdict::Cancelled, false)
            .unwrap_err();
        assert!(error.to_string().contains("already completed"), "{error}");
        assert_eq!(run_row(&store, "run-t").status, "completed");
    }

    #[cfg(unix)]
    #[test]
    fn settle_refuses_a_live_owner_without_force() {
        let store = BatonStore::memory().unwrap();
        add_run(&store, "run-live", Some(std::process::id()));
        add_run_task(&store, "run-live", "open", "running", None);
        let error = store
            .settle_orchestration_run("run-live", RunVerdict::Cancelled, false)
            .unwrap_err();
        assert!(
            error.to_string().contains("still owned by live process"),
            "{error}"
        );
        assert_eq!(run_row(&store, "run-live").status, "running");
        let settlement = store
            .settle_orchestration_run("run-live", RunVerdict::Cancelled, true)
            .unwrap();
        assert_eq!(settlement.tasks, 1);
        assert_eq!(run_row(&store, "run-live").status, "cancelled");
    }

    #[test]
    fn a_version_three_store_gains_the_turn_grant_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 3).unwrap();
        db.execute_batch(
            "CREATE TABLE turns (
               thread_id TEXT NOT NULL,
               turn INTEGER NOT NULL,
               provider TEXT NOT NULL,
               model TEXT,
               phase TEXT NOT NULL,
               error TEXT,
               provider_turn_id TEXT,
               started_at TEXT NOT NULL,
               ended_at TEXT,
               owner_pid INTEGER,
               owner_start TEXT,
               PRIMARY KEY (thread_id, turn)
             );",
        )
        .unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('turns') WHERE name = 'owner_grant_id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1, "the migration adds the grant column");
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn turn_rows_read_the_grant_owner() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "grant".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "work", false)
            .unwrap();
        let turn = store.get_turn_record(&thread.id, 1).unwrap().unwrap();
        assert_eq!(turn.owner_grant_id, None, "local work has no grant");

        store
            .write_execute(
                "UPDATE turns SET owner_grant_id = ? WHERE thread_id = ? AND turn = 1",
                params!["grant-1", thread.id],
            )
            .unwrap();
        let turn = store.get_turn_record(&thread.id, 1).unwrap().unwrap();
        assert_eq!(turn.owner_grant_id.as_deref(), Some("grant-1"));
        let listed = store.list_turn_records(&thread.id).unwrap();
        assert_eq!(listed[0].owner_grant_id.as_deref(), Some("grant-1"));
    }

    #[test]
    fn a_version_four_store_gains_the_grants_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 4).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'grants'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "the migration creates the grants table");
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_version_five_store_gains_append_only_audit_events() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 5).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        let table: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'audit_events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "the migration creates the audit table");
        let triggers: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'audit_events_no_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            triggers, 2,
            "the migration creates both append-only triggers"
        );
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_version_six_store_gains_the_audit_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            r#"
CREATE TABLE audit_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  actor TEXT NOT NULL,
  environment TEXT NOT NULL,
  thread_id TEXT,
  action TEXT NOT NULL,
  scope TEXT NOT NULL,
  confirmation TEXT NOT NULL,
  payload_digest TEXT NOT NULL,
  result TEXT NOT NULL,
  created_at TEXT NOT NULL,
  retention TEXT NOT NULL
);
"#,
        )
        .unwrap();
        db.execute(
            "INSERT INTO audit_events (actor, environment, thread_id, action, scope, confirmation, payload_digest, result, created_at, retention) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                "host_terminal",
                "installation",
                None::<String>,
                "grant.mint",
                "admin",
                "host_terminal",
                "a".repeat(64),
                "ok",
                "2026-11-01T00:00:00.000Z",
                "durable"
            ],
        )
        .unwrap();
        db.pragma_update(None, "user_version", 6).unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].target, None,
            "a row written before the column has no target"
        );
        let mut event = sample_audit_event("grant.mint");
        event.target = Some("grant-1".into());
        store.append_audit_event(&event).unwrap();
        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events[0].target.as_deref(), Some("grant-1"));
        assert_eq!(events[1].target, None);
    }

    #[test]
    fn audit_events_are_newest_first_and_append_only() {
        let store = BatonStore::memory().unwrap();
        let first = store
            .append_audit_event(&sample_audit_event("grant.mint"))
            .unwrap();
        let second = store
            .append_audit_event(&sample_audit_event("grant.revoke"))
            .unwrap();
        assert!(second.id > first.id);
        let listed = store.list_audit_events(10).unwrap();
        assert_eq!(listed[0].id, second.id);
        assert_eq!(listed[1].id, first.id);
        let limited = store.list_audit_events(1).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].id, second.id);

        let update = store
            .write_execute("UPDATE audit_events SET action = 'changed'", [])
            .unwrap_err();
        assert!(update.to_string().contains("audit_events_append_only"));
        let delete = store
            .write_execute("DELETE FROM audit_events", [])
            .unwrap_err();
        assert!(delete.to_string().contains("audit_events_append_only"));
        assert_eq!(store.list_audit_events(10).unwrap().len(), 2);
    }

    #[test]
    fn count_accepted_audit_events_filters_result_and_time() {
        let store = BatonStore::memory().unwrap();
        for (target, result) in [("a", "accepted"), ("b", "refused")] {
            let event = crate::audit::event_with_result(
                crate::audit::MCP_STDIO_ACTOR,
                "installation",
                Some(target),
                None,
                crate::audit::AuditAction::OrchestrationStartRequest,
                &serde_json::json!({}),
                result,
            )
            .unwrap();
            store.append_audit_event(&event).unwrap();
        }
        assert_eq!(
            store
                .count_accepted_audit_events_since(
                    "orchestration.start_request",
                    "1970-01-01T00:00:00.000Z"
                )
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .count_accepted_audit_events_since(
                    "orchestration.start_request",
                    "2999-01-01T00:00:00.000Z"
                )
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .count_accepted_audit_events_since("grant.mint", "1970-01-01T00:00:00.000Z")
                .unwrap(),
            0
        );
    }

    #[test]
    fn start_budget_reservations_are_atomic_across_handles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baton.sqlite");
        let first = BatonStore::open(&path).unwrap();
        let second = BatonStore::open(&path).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for (store, target) in [(first, "a"), (second, "b")] {
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let event = crate::audit::event_with_result(
                    crate::audit::MCP_STDIO_ACTOR,
                    "installation",
                    Some(target),
                    None,
                    crate::audit::AuditAction::OrchestrationStartRequest,
                    &serde_json::json!({}),
                    "accepted",
                )
                .unwrap();
                barrier.wait();
                store
                    .append_start_request_within_budget(&event, "1970-01-01T00:00:00.000Z", 1)
                    .unwrap()
            }));
        }
        let results = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>();
        let accepted = results
            .iter()
            .filter(|result| matches!(result, StartBudgetAppend::Accepted(_)))
            .count();
        assert_eq!(accepted, 1);
        let store = BatonStore::open_read_only(&path).unwrap();
        assert_eq!(
            store
                .count_accepted_audit_events_since(
                    "orchestration.start_request",
                    "1970-01-01T00:00:00.000Z"
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn a_grant_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let grant = sample_grant("00000000-0000-4000-8000-000000000001");
        let mut invalid = sample_audit_event("grant.mint");
        invalid.payload_digest = "short".into();
        assert!(store.insert_grant_with_audit(&grant, &invalid).is_err());
        assert!(store.find_grant_row(&grant.grant_id).unwrap().is_none());
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let event = store
            .insert_grant_with_audit(&grant, &sample_audit_event("grant.mint"))
            .unwrap();
        assert_eq!(event.action, "grant.mint");
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
        assert!(store.find_grant_row(&grant.grant_id).unwrap().is_some());
    }

    #[test]
    fn a_revoke_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let grant = sample_grant("00000000-0000-4000-8000-000000000002");
        store.insert_grant(&grant).unwrap();
        let mut invalid = sample_audit_event("grant.revoke");
        invalid.payload_digest = "short".into();
        assert!(store
            .revoke_grant_row_with_audit(&grant.grant_id, &invalid)
            .is_err());
        let untouched = store.find_grant_row(&grant.grant_id).unwrap().unwrap();
        assert!(untouched.revoked_at.is_none());
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let revocation = store
            .revoke_grant_row_with_audit(&grant.grant_id, &sample_audit_event("grant.revoke"))
            .unwrap()
            .expect("a present grant writes an audit event");
        assert_eq!(revocation.action, "grant.revoke");
        assert!(store
            .find_grant_row(&grant.grant_id)
            .unwrap()
            .unwrap()
            .revoked_at
            .is_some());
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_renewal_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let grant = sample_grant("00000000-0000-4000-8000-000000000003");
        let original = grant.expires_at.clone();
        store.insert_grant(&grant).unwrap();
        let later = (chrono::Utc::now() + chrono::Duration::days(60))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        let mut invalid = sample_audit_event("grant.renew");
        invalid.payload_digest = "short".into();
        assert!(store
            .renew_grant_row_with_audit(&grant.grant_id, &later, &invalid)
            .is_err());
        let untouched = store.find_grant_row(&grant.grant_id).unwrap().unwrap();
        assert_eq!(untouched.expires_at, original);
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let outcome = store
            .renew_grant_row_with_audit(&grant.grant_id, &later, &sample_audit_event("grant.renew"))
            .unwrap();
        let RenewGrantOutcome::Renewed(payload) = outcome else {
            panic!("a live grant renews: {outcome:?}");
        };
        assert_eq!(payload.previous_expires_at, original);
        assert_eq!(payload.grant.expires_at, later);
        assert_eq!(payload.event.action, "grant.renew");
        let stored = store.find_grant_row(&grant.grant_id).unwrap().unwrap();
        assert_eq!(stored.secret_hash, grant.secret_hash);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        let sooner = (chrono::Utc::now() + chrono::Duration::days(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let outcome = store
            .renew_grant_row_with_audit(
                &grant.grant_id,
                &sooner,
                &sample_audit_event("grant.renew"),
            )
            .unwrap();
        let RenewGrantOutcome::Renewed(payload) = outcome else {
            panic!("a live grant renews: {outcome:?}");
        };
        assert_eq!(payload.grant.expires_at, later, "a renewal never shortens");

        store.revoke_grant_row(&grant.grant_id).unwrap();
        let outcome = store
            .renew_grant_row_with_audit(&grant.grant_id, &later, &sample_audit_event("grant.renew"))
            .unwrap();
        assert_eq!(outcome, RenewGrantOutcome::Revoked);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 2);

        let outcome = store
            .renew_grant_row_with_audit(
                "00000000-0000-4000-8000-000000000004",
                &later,
                &sample_audit_event("grant.renew"),
            )
            .unwrap();
        assert_eq!(outcome, RenewGrantOutcome::Missing);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 2);
    }

    #[test]
    fn messages_after_a_cursor_page_forward_without_repeats() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "stream".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let first = store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "one")
            .unwrap();
        let second = store
            .add_message(&thread.id, 1, "assistant", Some("codex"), None, "two")
            .unwrap();
        let third = store
            .add_message(&thread.id, 2, "user", Some("codex"), None, "three")
            .unwrap();
        let other = store
            .create_thread(NewThread {
                title: "other".into(),
                cwd: "/other".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(&other.id, 1, "user", None, None, "elsewhere")
            .unwrap();

        let page = store.list_messages_after(&thread.id, 0, 2).unwrap();
        assert_eq!(
            page.iter().map(|message| message.id).collect::<Vec<_>>(),
            vec![first, second]
        );
        let page = store.list_messages_after(&thread.id, second, 5).unwrap();
        assert_eq!(
            page.iter().map(|message| message.id).collect::<Vec<_>>(),
            vec![third]
        );
        assert!(store
            .list_messages_after(&thread.id, third, 5)
            .unwrap()
            .is_empty());
        assert_eq!(
            store.list_messages_after(&thread.id, 0, 10).unwrap().len(),
            3
        );
    }

    #[test]
    fn terminal_result_rows_are_adjacent_and_stay_out_of_turn_context() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "terminal".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();

        let (command_id, output_id) = store
            .add_terminal_result(&thread.id, "printf hello", "exit 0", "hello\n")
            .unwrap();

        let rows = store.list_messages(&thread.id).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, command_id);
        assert_eq!(rows[0].role, "shell");
        assert_eq!(rows[0].turn, 0);
        assert_eq!(rows[0].text, "printf hello");
        assert_eq!(rows[1].id, output_id);
        assert_eq!(rows[1].role, "shell-output");
        assert_eq!(rows[1].turn, 0);
        assert_eq!(rows[1].text, "exit 0\nhello\n");
    }

    #[test]
    fn a_turn_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "audited".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let event = |thread_id: &str| {
            let mut event = sample_audit_event("turn.submit");
            event.actor = "host_engine".into();
            event.scope = "operate".into();
            event.confirmation = "host_session".into();
            event.thread_id = Some(thread_id.to_string());
            event
        };

        let mut invalid = event(&thread.id);
        invalid.payload_digest = "short".into();
        assert!(store
            .submit_turn_with_audit(
                &thread.id,
                ProviderId::Codex,
                Default::default(),
                "hello",
                false,
                &invalid
            )
            .is_err());
        assert!(store.list_messages(&thread.id).unwrap().is_empty());
        assert!(store.get_turn_record(&thread.id, 1).unwrap().is_none());
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let (turn, written) = store
            .submit_turn_with_audit(
                &thread.id,
                ProviderId::Codex,
                Default::default(),
                "hello",
                false,
                &event(&thread.id),
            )
            .unwrap();
        assert_eq!(turn, 1);
        assert_eq!(written.action, "turn.submit");
        assert_eq!(written.actor, "host_engine");
        assert_eq!(written.scope, "operate");
        assert_eq!(written.confirmation, "host_session");
        assert_eq!(written.thread_id.as_deref(), Some(thread.id.as_str()));
        assert_eq!(store.list_messages(&thread.id).unwrap().len(), 1);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        let refused = store
            .submit_turn_with_audit(
                &thread.id,
                ProviderId::Codex,
                Default::default(),
                "again",
                false,
                &event(&thread.id),
            )
            .unwrap_err();
        assert!(
            refused.downcast_ref::<SubmitRefused>().is_some(),
            "{refused}"
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn queue_edit_drafts_round_trip_and_replace() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "draft".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.enqueue_message(&thread.id, "first").unwrap();
        store.enqueue_message(&thread.id, "second").unwrap();
        let entries = store.list_queued_message_entries(&thread.id).unwrap();
        assert_eq!(store.load_queue_edit_draft(&thread.id).unwrap(), None);
        store
            .save_queue_edit_draft(&thread.id, entries[1].id, "draft one")
            .unwrap();
        assert_eq!(
            store.load_queue_edit_draft(&thread.id).unwrap(),
            Some(QueueEditDraft {
                queue_id: entries[1].id,
                body: "draft one".into(),
            })
        );
        store
            .save_queue_edit_draft(&thread.id, entries[0].id, "draft two")
            .unwrap();
        assert_eq!(
            store.load_queue_edit_draft(&thread.id).unwrap(),
            Some(QueueEditDraft {
                queue_id: entries[0].id,
                body: "draft two".into(),
            })
        );
        store.clear_queue_edit_draft(&thread.id).unwrap();
        assert_eq!(store.load_queue_edit_draft(&thread.id).unwrap(), None);
    }

    #[test]
    fn a_queue_rewrite_or_clear_discards_the_edit_draft() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "draft".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.enqueue_message(&thread.id, "first").unwrap();
        let id = store.list_queued_message_entries(&thread.id).unwrap()[0].id;
        store
            .save_queue_edit_draft(&thread.id, id, "draft")
            .unwrap();
        store
            .replace_queued_messages(&thread.id, &["rewritten".into()], 1)
            .unwrap();
        assert_eq!(store.load_queue_edit_draft(&thread.id).unwrap(), None);

        store.enqueue_message(&thread.id, "second").unwrap();
        let id = store.list_queued_message_entries(&thread.id).unwrap()[0].id;
        store
            .save_queue_edit_draft(&thread.id, id, "draft")
            .unwrap();
        store.clear_queued_messages(&thread.id).unwrap();
        assert_eq!(store.load_queue_edit_draft(&thread.id).unwrap(), None);

        store.enqueue_message(&thread.id, "third").unwrap();
        let id = store.list_queued_message_entries(&thread.id).unwrap()[0].id;
        store
            .save_queue_edit_draft(&thread.id, id, "draft")
            .unwrap();
        let mut event = sample_audit_event("queue.clear");
        event.thread_id = Some(thread.id.clone());
        event.scope = "admin".into();
        store
            .clear_queued_messages_with_audit(&thread.id, &event)
            .unwrap();
        assert_eq!(store.load_queue_edit_draft(&thread.id).unwrap(), None);
    }

    #[test]
    fn a_schema_27_store_gains_the_queue_edit_draft_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(store.load_queue_edit_draft("none").unwrap().is_none());
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE queue_edit_drafts; PRAGMA user_version = 27;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert!(store.load_queue_edit_draft("none").unwrap().is_none());
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let table: i64 = store
            .db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'queue_edit_drafts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table, 1);
    }

    #[test]
    fn queue_entries_keep_stable_ids_and_delete_by_id() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queue".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        for text in ["one", "two", "three"] {
            store.enqueue_message(&thread.id, text).unwrap();
        }
        let entries = store.list_queued_message_entries(&thread.id).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two", "three"]
        );
        let mut event = sample_audit_event("queue.delete");
        event.thread_id = Some(thread.id.clone());
        event.scope = "operate".into();
        let body = serde_json::json!({
            "thread_id": thread.id,
            "queue_id": entries[1].id,
            "deleted": true,
        })
        .to_string();
        let deleted = store
            .delete_queued_message_with_audit(
                &thread.id,
                entries[1].id,
                "delete-queue-1",
                "queue-delete",
                &body,
                &event,
            )
            .unwrap();
        let QueueDeleteOutcome::Deleted {
            message,
            event: audit,
        } = deleted
        else {
            panic!("the entry should be deleted: {deleted:?}");
        };
        assert_eq!(message.text, "two");
        assert_eq!(audit.action, "queue.delete");
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one", "three"]
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
        assert_eq!(
            store
                .delete_queued_message_with_audit(
                    &thread.id,
                    entries[1].id,
                    "delete-queue-1",
                    "queue-delete",
                    &body,
                    &event,
                )
                .unwrap(),
            QueueDeleteOutcome::Replayed(body.clone())
        );
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one", "three"]
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
        assert_eq!(
            store
                .delete_queued_message_with_audit(
                    &thread.id,
                    9999,
                    "delete-queue-missing",
                    "queue-delete",
                    &body,
                    &event,
                )
                .unwrap(),
            QueueDeleteOutcome::Missing
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
        let conflict = store
            .delete_queued_message_with_audit(
                &thread.id,
                entries[0].id,
                "delete-queue-1",
                "queue-other",
                &body,
                &event,
            )
            .unwrap();
        assert!(matches!(conflict, QueueDeleteOutcome::Conflict(_)));
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one", "three"]
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        let mut invalid = event.clone();
        invalid.payload_digest = "short".into();
        assert!(store
            .delete_queued_message_with_audit(
                &thread.id,
                entries[0].id,
                "delete-queue-invalid",
                "queue-delete",
                &body,
                &invalid,
            )
            .is_err());
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one", "three"]
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn edit_queued_message_with_audit_updates_row_clears_draft_and_replays() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queue edit".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.enqueue_message(&thread.id, "one").unwrap();
        store.enqueue_message(&thread.id, "two").unwrap();
        store.enqueue_message(&thread.id, "three").unwrap();
        let entries = store.list_queued_message_entries(&thread.id).unwrap();
        store
            .save_queue_edit_draft(&thread.id, entries[1].id, "wip draft")
            .unwrap();

        let mut event = sample_audit_event("queue.edit");
        event.thread_id = Some(thread.id.clone());
        event.scope = "operate".into();
        let body = serde_json::json!({
            "thread_id": thread.id,
            "queue_id": entries[1].id,
            "text": "two updated",
            "edited": true,
        })
        .to_string();
        let edited = store
            .edit_queued_message_with_audit(
                &QueueEditParams {
                    thread_id: &thread.id,
                    id: entries[1].id,
                    new_text: "two updated",
                    key: "edit-queue-1",
                    operation: "queue-edit",
                    response: &body,
                },
                &event,
            )
            .unwrap();
        let QueueEditOutcome::Edited {
            message,
            event: audit,
        } = edited
        else {
            panic!("expected edited outcome: {edited:?}");
        };
        assert_eq!(message.id, entries[1].id);
        assert_eq!(message.text, "two updated");
        assert_eq!(audit.action, "queue.edit");
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one", "two updated", "three"]
        );
        assert!(store.load_queue_edit_draft(&thread.id).unwrap().is_none());
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        assert_eq!(
            store
                .edit_queued_message_with_audit(
                    &QueueEditParams {
                        thread_id: &thread.id,
                        id: entries[1].id,
                        new_text: "ignored on replay",
                        key: "edit-queue-1",
                        operation: "queue-edit",
                        response: &body,
                    },
                    &event,
                )
                .unwrap(),
            QueueEditOutcome::Replayed(body.clone())
        );
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one", "two updated", "three"]
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        assert_eq!(
            store
                .edit_queued_message_with_audit(
                    &QueueEditParams {
                        thread_id: &thread.id,
                        id: 9999,
                        new_text: "missing",
                        key: "edit-queue-missing",
                        operation: "queue-edit",
                        response: &body,
                    },
                    &event,
                )
                .unwrap(),
            QueueEditOutcome::Missing
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_queue_clear_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queue".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.enqueue_message(&thread.id, "one").unwrap();
        let mut invalid = sample_audit_event("queue.clear");
        invalid.thread_id = Some(thread.id.clone());
        invalid.payload_digest = "short".into();
        assert!(store
            .clear_queued_messages_with_audit(&thread.id, &invalid)
            .is_err());
        assert_eq!(
            store.list_queued_messages(&thread.id).unwrap(),
            vec!["one".to_string()]
        );
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let mut valid = sample_audit_event("queue.clear");
        valid.thread_id = Some(thread.id.clone());
        let event = store
            .clear_queued_messages_with_audit(&thread.id, &valid)
            .unwrap();
        assert_eq!(event.action, "queue.clear");
        assert_eq!(event.thread_id.as_deref(), Some(thread.id.as_str()));
        assert!(store.list_queued_messages(&thread.id).unwrap().is_empty());
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_fork_and_its_audit_event_commit_together() {
        let store = BatonStore::memory().unwrap();
        let source = store
            .create_thread(NewThread {
                title: "source".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&source.id, ProviderId::Codex, None, "hello", false)
            .unwrap();
        store
            .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
            .unwrap();

        let mut invalid = sample_audit_event("thread.fork");
        invalid.payload_digest = "short".into();
        assert!(store
            .fork_thread_through_turn_with_audit(&source.id, "fork", Some(1), &invalid)
            .is_err());
        assert_eq!(store.list_threads(None).unwrap().len(), 1);
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let (forked, audit) = store
            .fork_thread_through_turn_with_audit(
                &source.id,
                "fork",
                Some(1),
                &sample_audit_event("thread.fork"),
            )
            .unwrap();
        assert_ne!(forked.id, source.id);
        assert_eq!(audit.action, "thread.fork");
        assert_eq!(audit.thread_id.as_deref(), Some(forked.id.as_str()));
        assert_eq!(store.list_threads(None).unwrap().len(), 2);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn a_fork_keeps_its_copied_messages_after_the_source_is_archived() {
        let store = BatonStore::memory().unwrap();
        let source = store
            .create_thread(NewThread {
                title: "source".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&source.id, ProviderId::Codex, None, "hello", false)
            .unwrap();
        store
            .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
            .unwrap();
        let forked = store
            .fork_thread_through_turn(&source.id, "fork", Some(1))
            .unwrap();
        let copied = store.list_messages(&forked.id).unwrap();
        assert_eq!(copied.len(), 1);
        assert_eq!(copied[0].text, "hello");
        assert_eq!(
            store.archive_thread(&source.id).unwrap(),
            ArchiveOutcome::Archived
        );
        assert!(store
            .get_thread(&source.id)
            .unwrap()
            .expect("source thread")
            .archived_at
            .is_some());
        assert_eq!(store.list_messages(&forked.id).unwrap().len(), 1);
        assert_eq!(store.list_messages(&source.id).unwrap().len(), 1);
    }

    #[test]
    fn a_side_chat_clears_a_persistent_effort_but_a_normal_fork_keeps_it() {
        let store = BatonStore::memory().unwrap();
        let source = store
            .create_thread(NewThread {
                title: "source".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_effort(&source.id, Some("persistent"))
            .unwrap();
        store
            .submit_turn(&source.id, ProviderId::Codex, None, "hello", false)
            .unwrap();
        store
            .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
            .unwrap();

        let forked = store
            .fork_thread_through_turn(&source.id, "fork", None)
            .unwrap();
        assert_eq!(
            forked.reasoning_effort.as_deref(),
            Some("persistent"),
            "a normal fork keeps the parent pin"
        );

        let side = store.fork_side_chat(&source.id, "side", None).unwrap();
        assert_eq!(
            side.reasoning_effort, None,
            "a side chat does not inherit a persistent effort"
        );
        assert_eq!(
            store
                .get_thread(&side.id)
                .unwrap()
                .unwrap()
                .reasoning_effort,
            None,
            "the cleared effort is stored, not only returned"
        );
        assert_eq!(
            store
                .get_thread(&source.id)
                .unwrap()
                .unwrap()
                .reasoning_effort
                .as_deref(),
            Some("persistent"),
            "the source keeps its pin"
        );
        assert!(store.side_chat_source(&side.id).unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_client_open_refuses_an_old_store_with_a_live_host_without_running_ddl() {
        use crate::claim::{acquire, ClaimOutcome, SystemProbe};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host_id = uuid::Uuid::new_v4().to_string();
        let host = BatonStore::open_hosted(&path, &host_id).unwrap();
        assert!(matches!(
            acquire(&host, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "user_version", 4).unwrap();
        }
        let error = match BatonStore::open_client(&path, None) {
            Ok(_) => panic!("a live host must refuse the client"),
            Err(error) => error,
        };
        assert!(error.downcast_ref::<ClientRefusal>().is_some(), "{error}");
        {
            let db = Connection::open(&path).unwrap();
            let version: i64 = db
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, 4, "a refused client does not migrate the store");
        }
        assert!(host.release_host_claim(&host_id).unwrap());
        drop(BatonStore::open_client(&path, None).unwrap());
        let db = Connection::open(&path).unwrap();
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_client_open_migrates_an_old_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        drop(db);

        let store = BatonStore::open_client(&path, None).unwrap();
        store
            .create_thread(NewThread {
                title: "migrated".into(),
                cwd: "/client".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let db = Connection::open(&path).unwrap();
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn read_only_open_reads_without_running_ddl_or_allowing_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            thread_for_archive(&store, "read-only");
        }
        let db = Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE plans").unwrap();
        drop(db);

        let store = BatonStore::open_read_only(&path).unwrap();
        assert_eq!(store.list_threads(None).unwrap().len(), 1);
        let error = store
            .create_thread(NewThread {
                title: "write".into(),
                cwd: "/tmp/read-only".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap_err();
        assert!(
            error.to_string().to_ascii_lowercase().contains("readonly")
                || error.to_string().to_ascii_lowercase().contains("read-only"),
            "{error}"
        );
        drop(store);
        let db = Connection::open(&path).unwrap();
        let plans: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'plans'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(plans, 0, "read-only open must not run schema DDL");
    }

    #[test]
    fn read_only_open_refuses_an_unversioned_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        drop(Connection::open(&path).unwrap());
        let error = BatonStore::open_read_only(&path)
            .err()
            .expect("schema refusal");
        assert!(error.to_string().contains("schema_too_old"), "{error}");
    }

    #[test]
    fn read_only_open_refuses_a_future_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(db);
        let error = BatonStore::open_read_only(&path)
            .err()
            .expect("schema refusal");
        assert!(error.to_string().contains("schema_too_new"), "{error}");
    }

    #[test]
    fn host_connection_refuses_old_and_future_schemas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        drop(BatonStore::open(&path).unwrap());
        {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "user_version", SCHEMA_VERSION - 1)
                .unwrap();
        }
        let old = BatonStore::open_host_connection(&path, None)
            .err()
            .expect("an old schema must be refused");
        assert!(old.to_string().contains("schema_too_old"), "{old}");
        {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let future = BatonStore::open_host_connection(&path, None)
            .err()
            .expect("a future schema must be refused");
        assert!(future.to_string().contains("schema_too_new"), "{future}");
    }

    #[cfg(unix)]
    #[test]
    fn host_connection_keeps_write_fencing_for_the_live_host() {
        use crate::claim::{acquire, ClaimOutcome, SystemProbe};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host_id = uuid::Uuid::new_v4().to_string();
        let host = BatonStore::open_hosted(&path, &host_id).unwrap();
        assert!(matches!(
            acquire(&host, dir.path(), &host_id, &SystemProbe).unwrap(),
            ClaimOutcome::Claimed(_)
        ));

        let fresh = BatonStore::open_host_connection(&path, Some(&host_id)).unwrap();
        assert_eq!(fresh.db_path(), Some(path.as_path()));
        assert_eq!(fresh.host_id(), Some(host_id.as_str()));
        fresh
            .create_thread(NewThread {
                title: "fresh".into(),
                cwd: dir.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .expect("a fresh connection with the live host id can write");

        let wrong = BatonStore::open_host_connection(&path, Some("stale-host")).unwrap();
        let error = wrong
            .create_thread(NewThread {
                title: "wrong".into(),
                cwd: dir.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap_err();
        assert!(error.to_string().contains("not_the_host"), "{error}");
        assert!(error.downcast_ref::<NotTheHost>().is_some(), "{error}");

        let anonymous = BatonStore::open_host_connection(&path, None).unwrap();
        let error = anonymous
            .create_thread(NewThread {
                title: "anonymous".into(),
                cwd: dir.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap_err();
        assert!(error.to_string().contains("not_the_host"), "{error}");
    }

    #[test]
    fn read_host_claim_any_schema_reads_a_store_from_another_release() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        drop(BatonStore::open(&path).unwrap());
        let db = Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO host_claim (singleton, host_id, kind, installation_id, pid, process_start, claimed_at, heartbeat_at) VALUES (1, 'old-host', 'serve', 'installation', 4321, 'start', 'now', 'now')",
            [],
        )
        .unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION - 1)
            .unwrap();
        drop(db);

        let strict = BatonStore::open_read_only(&path)
            .err()
            .expect("read-only open refuses another release's schema");
        assert!(strict.to_string().contains("schema_too_old"), "{strict}");
        let claim = BatonStore::read_host_claim_any_schema(&path)
            .unwrap()
            .expect("the claim is readable across schema versions");
        assert_eq!(claim.host_id, "old-host");
        assert_eq!(claim.pid, 4321);
        assert_eq!(claim.process_start, "start");

        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(db);
        assert_eq!(
            BatonStore::read_host_claim_any_schema(&path)
                .unwrap()
                .expect("the claim is readable from a newer store")
                .pid,
            4321
        );
    }

    #[test]
    fn read_host_claim_any_schema_treats_a_pre_claim_store_as_unclaimed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        drop(db);
        assert!(BatonStore::read_host_claim_any_schema(&path)
            .unwrap()
            .is_none());

        let path = dir.path().join("no-claim-table.sqlite");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 2).unwrap();
        drop(db);
        assert!(BatonStore::read_host_claim_any_schema(&path)
            .unwrap()
            .is_none());
    }

    #[test]
    fn schema_too_new_message_names_versions_and_upgrade_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store_schema = SCHEMA_VERSION + 1;
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", store_schema)
            .unwrap();
        drop(db);

        let message = BatonStore::open_read_only(&path)
            .err()
            .expect("schema refusal")
            .to_string();

        assert!(
            message.starts_with(&format!(
                "schema_too_new: store schema {store_schema}, this binary expects {SCHEMA_VERSION}"
            )),
            "{message}"
        );
        assert!(
            message.contains("brew upgrade billy-enrizky/baton/baton"),
            "{message}"
        );
        assert!(
            message.contains(
                "curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh"
            ),
            "{message}"
        );
        assert!(
            message.contains("remove the older `baton` earlier in PATH"),
            "{message}"
        );
    }

    fn stored_plan(provider: ProviderId, content: &str) -> StoredPlan {
        let provider = crate::types::ProviderKey::from(provider);
        StoredPlan {
            provider,
            plan_id: Some("plan-1".into()),
            turn_id: Some("turn-1".into()),
            entries: vec![crate::types::PlanEntry {
                content: content.into(),
                status: "in_progress".into(),
                priority: Some("high".into()),
                kind: crate::types::PlanKind::Items,
                uri: None,
            }],
            explanation: Some("two steps".into()),
        }
    }

    fn thread_for_archive(store: &BatonStore, title: &str) -> ThreadRow {
        store
            .create_thread(NewThread {
                title: title.to_string(),
                cwd: "/tmp/archive-test".to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
    }

    fn sample_rate_limits() -> crate::types::RateLimitInfo {
        crate::types::RateLimitInfo {
            plan_type: Some("plus".into()),
            primary: Some(crate::types::RateLimitWindow {
                used_percent: 12,
                window_duration_mins: Some(300),
                resets_at: Some(1_767_000_000),
            }),
            secondary: None,
            credits_balance: Some("12.50".into()),
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            local_usage: None,
            reset_credits: None,
            reported_at: "2026-11-26T03:00:00Z".into(),
        }
    }

    #[test]
    fn a_derived_title_does_not_overwrite_an_explicit_rename() {
        let store = BatonStore::memory().unwrap();
        let thread = thread_for_archive(&store, "New thread");
        assert!(store
            .rename_thread_if_placeholder(&thread.id, "Derived title")
            .unwrap());
        assert_eq!(
            store.get_thread(&thread.id).unwrap().unwrap().title,
            "Derived title"
        );

        let second = thread_for_archive(&store, "New thread");
        store.rename_thread(&second.id, "Explicit title").unwrap();
        assert!(!store
            .rename_thread_if_placeholder(&second.id, "Derived title")
            .unwrap());
        assert_eq!(
            store.get_thread(&second.id).unwrap().unwrap().title,
            "Explicit title"
        );
    }

    #[test]
    fn rate_limits_round_trip_and_skip_invalid_rows() {
        let store = BatonStore::memory().unwrap();
        let info = sample_rate_limits();
        store.save_rate_limits(ProviderId::Codex, &info).unwrap();
        let loaded = store.load_rate_limits().unwrap();
        assert_eq!(loaded.get(&ProviderId::Codex), Some(&info));

        store
            .db
            .execute(
                "INSERT INTO provider_rate_limits (provider, info, updated_at) VALUES ('claude', 'not json', 'now')",
                [],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO provider_rate_limits (provider, info, updated_at) VALUES ('retired', '{}', 'now')",
                [],
            )
            .unwrap();
        let loaded = store.load_rate_limits().unwrap();
        assert_eq!(loaded.len(), 1, "invalid and unknown providers are skipped");
        assert_eq!(loaded.get(&ProviderId::Codex), Some(&info));

        let updated = crate::types::RateLimitInfo {
            primary: Some(crate::types::RateLimitWindow {
                used_percent: 40,
                window_duration_mins: Some(300),
                resets_at: None,
            }),
            ..info.clone()
        };
        store.save_rate_limits(ProviderId::Codex, &updated).unwrap();
        assert_eq!(
            store
                .load_rate_limits()
                .unwrap()
                .get(&ProviderId::Codex)
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .used_percent,
            40,
            "a newer snapshot replaces the row"
        );
    }

    #[test]
    fn rate_limits_are_stored_per_profile_binding() {
        let store = BatonStore::memory().unwrap();
        let mut work = sample_rate_limits();
        work.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 2,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let mut personal = sample_rate_limits();
        personal.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 1,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), None, &work)
            .unwrap();
        store
            .save_rate_limits_for(ProviderId::Codex, Some("personal"), None, &personal)
            .unwrap();
        let load = |profile: &str| {
            store
                .load_rate_limits_matching(|_| Some(RateLimitBinding::new(Some(profile), None)))
                .unwrap()
        };
        assert_eq!(
            load("work")[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            2
        );
        assert_eq!(
            load("personal")[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            1
        );

        let sparse = sample_rate_limits();
        let merged = store
            .merge_rate_limits_for(ProviderId::Codex, Some("work"), None, &sparse, None)
            .unwrap();
        assert_eq!(
            merged.reset_credits.as_ref().unwrap().available_count,
            2,
            "a sparse update keeps the receiving binding's saved count"
        );
        assert_eq!(
            load("work")[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            2
        );
        assert_eq!(
            load("personal")[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            1,
            "another binding's row is untouched"
        );
    }

    #[test]
    fn a_newer_live_snapshot_supplies_omitted_credits_from_the_saved_row() {
        let store = BatonStore::memory().unwrap();
        let mut saved = sample_rate_limits();
        saved.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 2,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), None, &saved)
            .unwrap();
        let mut live = sample_rate_limits();
        live.reported_at = "2026-11-26T04:00:00Z".into();
        live.reset_credits = None;
        let mut incoming = sample_rate_limits();
        incoming.reported_at = "2026-11-26T05:00:00Z".into();
        let merged = store
            .merge_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                None,
                &incoming,
                Some(&live),
            )
            .unwrap();
        assert_eq!(
            merged
                .reset_credits
                .as_ref()
                .map(|credits| credits.available_count),
            Some(2),
            "a newer live copy without credits must not discard the saved count"
        );
        assert_eq!(merged.reported_at, "2026-11-26T05:00:00Z");
        let restored = store
            .load_rate_limits_matching(|_| Some(RateLimitBinding::new(Some("work"), None)))
            .unwrap();
        assert_eq!(
            restored[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .map(|credits| credits.available_count),
            Some(2)
        );

        let mut newer_live = sample_rate_limits();
        newer_live.reported_at = "2026-11-26T06:00:00Z".into();
        newer_live.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 0,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let mut later = sample_rate_limits();
        later.reported_at = "2026-11-26T07:00:00Z".into();
        let merged = store
            .merge_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                None,
                &later,
                Some(&newer_live),
            )
            .unwrap();
        assert_eq!(
            merged
                .reset_credits
                .as_ref()
                .map(|credits| credits.available_count),
            Some(0),
            "a newer live copy's explicit count replaces the saved count"
        );
    }

    #[test]
    fn profile_delete_and_rename_move_rate_limit_rows() {
        let store = BatonStore::memory().unwrap();
        let mut work = sample_rate_limits();
        work.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 2,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let mut work_other = work.clone();
        work_other.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 1,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let mut personal = sample_rate_limits();
        personal.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 5,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), Some("digest-a"), &work)
            .unwrap();
        store
            .save_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                Some("digest-b"),
                &work_other,
            )
            .unwrap();
        store
            .save_rate_limits_for(ProviderId::Codex, Some("personal"), None, &personal)
            .unwrap();
        store
            .rename_profile_references(ProviderId::Codex, "work", "office")
            .unwrap();
        let load = |profile: &str, digest: Option<&str>| {
            store
                .load_rate_limits_matching(|_| Some(RateLimitBinding::new(Some(profile), digest)))
                .unwrap()
        };
        assert!(load("work", Some("digest-a")).is_empty());
        assert_eq!(
            load("office", Some("digest-a"))[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            2
        );
        assert_eq!(
            load("office", Some("digest-b"))[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            1
        );
        assert_eq!(
            load("personal", None)[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            5
        );
        assert!(
            store
                .rename_profile_references(ProviderId::Codex, "personal", "office")
                .is_err(),
            "renaming onto a profile with a saved rate-limit row must fail"
        );

        store
            .clear_profile_references(ProviderId::Codex, "office")
            .unwrap();
        assert!(load("office", Some("digest-a")).is_empty());
        assert!(load("office", Some("digest-b")).is_empty());
        assert_eq!(
            load("personal", None)[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            5,
            "deleting another profile leaves this row alone"
        );

        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), Some("digest-a"), &work)
            .unwrap();
        assert_eq!(
            load("work", Some("digest-a"))[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            2,
            "a recreated profile starts from its new save, not a deleted row"
        );
    }

    #[test]
    fn a_credit_only_snapshot_keeps_saved_quota_evidence() {
        let store = BatonStore::memory().unwrap();
        let mut full = sample_rate_limits();
        full.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 2,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), Some("digest-a"), &full)
            .unwrap();
        let credit_only = crate::types::RateLimitInfo {
            plan_type: None,
            primary: None,
            secondary: None,
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            reset_credits: Some(crate::types::RateLimitResetCredits {
                available_count: 0,
                next_expires_at: None,
                credits: Vec::new(),
            }),
            local_usage: None,
            reported_at: "2026-11-26T04:00:00Z".into(),
        };
        let merged = store
            .merge_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                Some("digest-a"),
                &credit_only,
                None,
            )
            .unwrap();
        assert_eq!(merged.primary.as_ref().unwrap().used_percent, 12);
        assert_eq!(merged.credits_balance.as_deref(), Some("12.50"));
        assert_eq!(merged.reset_credits.as_ref().unwrap().available_count, 0);
        assert_eq!(
            merged.reported_at, "2026-11-26T03:00:00Z",
            "a credit-only reply keeps the quota report time so stale quota never reads as fresh"
        );
        let stored = store
            .load_rate_limits_matching(|_| {
                Some(RateLimitBinding::new(Some("work"), Some("digest-a")))
            })
            .unwrap();
        assert_eq!(
            stored[&ProviderId::Codex]
                .primary
                .as_ref()
                .unwrap()
                .used_percent,
            12
        );
        assert_eq!(
            stored[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            0
        );

        let mut later = credit_only.clone();
        later.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 1,
            next_expires_at: None,
            credits: Vec::new(),
        });
        later.reported_at = "2026-11-26T05:00:00Z".into();
        let merged = store
            .merge_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                Some("digest-a"),
                &later,
                None,
            )
            .unwrap();
        assert_eq!(merged.reset_credits.as_ref().unwrap().available_count, 1);
        assert_eq!(
            merged.reported_at, "2026-11-26T03:00:00Z",
            "quota evidence still carries the time it was last reported"
        );
    }

    #[test]
    fn a_quota_reply_reports_its_time_and_keeps_saved_reset_credits() {
        let store = BatonStore::memory().unwrap();
        let mut full = sample_rate_limits();
        full.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 2,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), None, &full)
            .unwrap();
        let mut reply = sample_rate_limits();
        reply.reported_at = "2026-11-26T05:00:00Z".into();
        reply.primary.as_mut().unwrap().used_percent = 40;
        let merged = store
            .merge_rate_limits_for(ProviderId::Codex, Some("work"), None, &reply, None)
            .unwrap();
        assert_eq!(merged.primary.as_ref().unwrap().used_percent, 40);
        assert_eq!(merged.reset_credits.as_ref().unwrap().available_count, 2);
        assert_eq!(
            merged.reported_at, "2026-11-26T05:00:00Z",
            "a quota reply stamps its own report time"
        );
    }

    #[test]
    fn a_tied_report_time_prefers_the_live_snapshot_for_missing_fields() {
        let store = BatonStore::memory().unwrap();
        let mut saved = sample_rate_limits();
        saved.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 2,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), None, &saved)
            .unwrap();
        let mut live = saved.clone();
        live.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 0,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let incoming = sample_rate_limits();
        let merged = store
            .merge_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                None,
                &incoming,
                Some(&live),
            )
            .unwrap();
        assert_eq!(
            merged.reset_credits.as_ref().unwrap().available_count,
            0,
            "a tie uses the open thread's latest merged snapshot"
        );
    }

    #[test]
    fn a_stale_live_snapshot_does_not_override_a_newer_saved_row() {
        let store = BatonStore::memory().unwrap();
        let mut newer = sample_rate_limits();
        newer.reported_at = "2026-11-26T04:00:00Z".into();
        newer.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 5,
            next_expires_at: None,
            credits: Vec::new(),
        });
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), None, &newer)
            .unwrap();
        let mut older_live = sample_rate_limits();
        older_live.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 1,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let incoming = sample_rate_limits();
        let merged = store
            .merge_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                None,
                &incoming,
                Some(&older_live),
            )
            .unwrap();
        assert_eq!(
            merged.reset_credits.as_ref().unwrap().available_count,
            5,
            "the newer saved row supplies the omitted fields"
        );
        assert_eq!(
            merged.reported_at, "2026-11-26T03:00:00Z",
            "a quota reply always stamps its own report time"
        );
    }

    #[test]
    fn a_version_40_store_migrates_rate_limits_to_binding_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "DROP TABLE provider_rate_limits;
             CREATE TABLE provider_rate_limits (
               provider TEXT PRIMARY KEY,
               info TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               codex_profile_digest TEXT
             );
             INSERT INTO provider_rate_limits (provider, info, updated_at, codex_profile_digest)
               VALUES ('codex', '{\"plan_type\":\"plus\"}', 'now', 'digest-a');
             PRAGMA user_version = 40;",
        )
        .unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        let primary_key: Vec<String> = {
            let mut statement = store
                .db
                .prepare(
                    "SELECT name FROM pragma_table_info('provider_rate_limits') WHERE pk > 0 ORDER BY pk",
                )
                .unwrap();
            statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(
            primary_key,
            vec!["provider", "profile", "codex_profile_digest"]
        );
        let legacy: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM provider_rate_limits", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(legacy, 0, "unattributed schema-40 rows are dropped");
        let info = sample_rate_limits();
        store
            .save_rate_limits_for(ProviderId::Codex, Some("work"), Some("digest-a"), &info)
            .unwrap();
        store
            .save_rate_limits_for(ProviderId::Codex, Some("personal"), Some("digest-b"), &info)
            .unwrap();
        let rows: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM provider_rate_limits", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[test]
    fn a_provider_only_rate_limit_table_keeps_rows_with_a_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let store = BatonStore::open(&path).unwrap();
        drop(store);
        let mut kept = sample_rate_limits();
        kept.reset_credits = Some(crate::types::RateLimitResetCredits {
            available_count: 3,
            next_expires_at: None,
            credits: Vec::new(),
        });
        let kept = serde_json::to_string(&kept).unwrap();
        let other = serde_json::to_string(&sample_rate_limits()).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(&format!(
            "DROP TABLE provider_rate_limits;
             CREATE TABLE provider_rate_limits (
               provider TEXT PRIMARY KEY,
               info TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               codex_profile_digest TEXT,
               profile TEXT
             );
             INSERT INTO provider_rate_limits (provider, info, updated_at, codex_profile_digest, profile)
               VALUES ('codex', '{kept}', 'now', 'digest-a', 'work');
             INSERT INTO provider_rate_limits (provider, info, updated_at, codex_profile_digest, profile)
               VALUES ('claude', '{other}', 'now', NULL, NULL);"
        ))
        .unwrap();
        drop(db);

        let store = BatonStore::open(&path).unwrap();
        let rows: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM provider_rate_limits", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 1, "only the row with a recorded profile survives");
        let loaded = store
            .load_rate_limits_matching(|_| {
                Some(RateLimitBinding::new(Some("work"), Some("digest-a")))
            })
            .unwrap();
        assert_eq!(
            loaded[&ProviderId::Codex]
                .reset_credits
                .as_ref()
                .unwrap()
                .available_count,
            3
        );
    }

    #[test]
    fn archive_hides_a_thread_and_unarchive_restores_it() {
        let store = BatonStore::memory().unwrap();
        let thread = thread_for_archive(&store, "later");
        assert_eq!(
            store.archive_thread(&thread.id).unwrap(),
            ArchiveOutcome::Archived
        );
        assert!(
            store.list_threads(None).unwrap().is_empty(),
            "the default list hides archived threads"
        );
        assert_eq!(store.list_threads_all(None).unwrap().len(), 1);
        assert!(store.list_threads_display_all(None).unwrap()[0]
            .archived_at
            .is_some());
        assert_eq!(
            store.unarchive_thread(&thread.id).unwrap(),
            ArchiveOutcome::Unarchived
        );
        assert_eq!(store.list_threads(None).unwrap().len(), 1);
        assert_eq!(
            store.unarchive_thread(&thread.id).unwrap(),
            ArchiveOutcome::NotArchived
        );
    }

    #[test]
    fn archive_refuses_a_running_turn_and_clears_a_snooze() {
        let store = BatonStore::memory().unwrap();
        let thread = thread_for_archive(&store, "busy");
        let until = "2099-01-01T00:00:00Z";
        store.set_thread_snoozed(&thread.id, until).unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        assert_eq!(
            store.archive_thread(&thread.id).unwrap(),
            ArchiveOutcome::RunningTurn
        );
        assert_eq!(store.list_threads(None).unwrap().len(), 1);
        store
            .finish_turn_record(&thread.id, 1, crate::types::TurnPhase::Completed, None)
            .unwrap();
        assert_eq!(
            store.archive_thread(&thread.id).unwrap(),
            ArchiveOutcome::Archived
        );
        let archived = store.list_threads_all(None).unwrap().remove(0);
        assert!(archived.archived_at.is_some());
        assert!(
            archived.snoozed_until.is_none(),
            "archive supersedes snooze"
        );
        assert_eq!(
            store.archive_thread(&thread.id).unwrap(),
            ArchiveOutcome::AlreadyArchived
        );
        assert_eq!(
            store.archive_thread("missing").unwrap(),
            ArchiveOutcome::NotFound
        );
    }

    #[test]
    fn archive_survives_a_store_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let thread_id = {
            let store = BatonStore::open(&path).unwrap();
            let thread = thread_for_archive(&store, "persisted");
            store.archive_thread(&thread.id).unwrap();
            thread.id
        };
        let store = BatonStore::open(&path).unwrap();
        assert!(store.list_threads(None).unwrap().is_empty());
        let archived = store.list_threads_all(None).unwrap().remove(0);
        assert_eq!(archived.id, thread_id);
        assert!(archived.archived_at.is_some());
    }

    const THREAD_OWNED_TABLES: &[&str] = &[
        "turns",
        "provider_sessions",
        "thread_profiles",
        "live_replies",
        "messages",
        "review_notes",
        "review_viewed",
        "queued_messages",
        "queue_edit_drafts",
        "subagents",
        "notifications",
        "side_chats",
        "checkpoints",
        "usage",
        "plans",
        "idempotent_requests",
        "schedules",
        "schedule_runs",
        "pending_resumes",
        "turn_auto_continuations",
    ];

    fn seed_thread_owned_rows(store: &BatonStore, id: &str) {
        let now = "2026-01-01T00:00:00Z";
        let db = &store.db;
        db.execute(
            "INSERT INTO turns (thread_id, turn, provider, phase, started_at) VALUES (?1, 1, 'codex', 'completed', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO provider_sessions (thread_id, provider, native_session_id, updated_at) VALUES (?1, 'codex', 'native', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO thread_profiles (thread_id, provider, profile, updated_at) VALUES (?1, 'codex', 'default', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO live_replies (thread_id, text, updated_at) VALUES (?1, 'live', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO messages (thread_id, turn, role, text, created_at) VALUES (?1, 1, 'user', 'hi', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO review_notes (thread_id, turn, path, line, added, body, diff_fingerprint, created_at) VALUES (?1, 1, 'a.rs', 1, 1, 'note', 'fp', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO review_viewed (thread_id, turn, path, diff_fingerprint, viewed_at) VALUES (?1, 1, 'a.rs', 'fp', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?1, 'queued', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO queue_edit_drafts (thread_id, queue_id, body, updated_at) VALUES (?1, 1, 'draft', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO subagents (thread_id, turn, provider, name, status, started_at) VALUES (?1, 1, 'codex', 'worker', 'done', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO notifications (thread_id, kind, message, created_at) VALUES (?1, 'done', 'finished', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO side_chats (thread_id, source_thread_id, created_at) VALUES (?1, 'source', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO checkpoints (thread_id, turn, git_ref, created_at) VALUES (?1, 1, 'refs/baton/checkpoints/x/1', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO usage (thread_id, turn, provider, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, created_at) VALUES (?1, 1, 'codex', 1, 2, 0, 0, ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO plans (thread_id, provider, entries, updated_at) VALUES (?1, 'codex', '[]', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO idempotent_requests (key, operation, thread_id, response, created_at) VALUES (?1 || '-key', 'turn.submit', ?1, '{}', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO schedules (id, thread_id, prompt, expression, next_run_at, created_at) VALUES (?1 || '-sched', ?1, 'run', '0 * * * *', ?2, ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO schedule_runs (id, schedule_id, thread_id, trigger, status, created_at) VALUES (?1 || '-run', ?1 || '-sched', ?1, 'manual', 'ok', ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO pending_resumes (thread_id, turn, provider, prompt, due_at, reset_stamp, created_at) VALUES (?1, 1, 'codex', 'resume', 1, 1, ?2)",
            params![id, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO turn_auto_continuations (thread_id, turn, created_at) VALUES (?1, 1, ?2)",
            params![id, now],
        )
        .unwrap();
    }

    fn count_thread_rows(store: &BatonStore, table: &str, id: &str) -> i64 {
        store
            .db
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE thread_id = ?"),
                params![id],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn delete_thread_removes_every_owned_row_and_keeps_unrelated_threads() {
        let store = BatonStore::memory().unwrap();
        let doomed = thread_for_archive(&store, "doomed");
        let kept = thread_for_archive(&store, "kept");
        let side = store
            .create_thread_with_id(
                NewThread {
                    title: "side".to_string(),
                    cwd: "/tmp/archive-test".to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                },
                "side-child".to_string(),
            )
            .unwrap();
        seed_thread_owned_rows(&store, &doomed.id);
        seed_thread_owned_rows(&store, &kept.id);
        store.mark_side_chat(&side.id, &doomed.id).unwrap();

        // Shared, non-thread-owned rows must survive deletion.
        store
            .db
            .execute(
                "INSERT INTO prompt_history (cwd, text, created_at) VALUES ('/tmp/archive-test', 'prompt', 'now')",
                [],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO memories (scope, cwd, text, created_at, updated_at) VALUES ('project', '/tmp/archive-test', 'memory', 'now', 'now')",
                [],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO recent_files (project_path, path, picked_at) VALUES ('/tmp/archive-test', 'a.rs', 'now')",
                [],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO projects (root, name, added_at, last_opened_at) VALUES ('/tmp/archive-test', 'test', 'now', 'now')",
                [],
            )
            .unwrap();

        assert_eq!(
            store.delete_thread(&doomed.id).unwrap(),
            DeleteOutcome::Deleted {
                ids: vec![doomed.id.clone(), side.id.clone()],
            }
        );
        assert!(store.get_thread(&doomed.id).unwrap().is_none());
        assert!(store.get_thread(&side.id).unwrap().is_none());
        assert!(store.get_thread(&kept.id).unwrap().is_some());
        for table in THREAD_OWNED_TABLES {
            assert_eq!(
                count_thread_rows(&store, table, &doomed.id),
                0,
                "{table} kept a deleted thread row"
            );
            assert_eq!(
                count_thread_rows(&store, table, &kept.id),
                1,
                "{table} deleted an unrelated thread row"
            );
        }
        assert_eq!(count_thread_rows(&store, "side_chats", &side.id), 0);
        // Native rewinds are open work, so the refusal test owns that path.
        assert_eq!(count_thread_rows(&store, "native_rewinds", &doomed.id), 0);
        assert!(store.list_audit_events(10).unwrap().is_empty());

        let count = |table: &str| -> i64 {
            store
                .db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        assert_eq!(count("prompt_history"), 1);
        assert_eq!(count("memories"), 1);
        assert_eq!(count("recent_files"), 1);
        assert_eq!(count("projects"), 1);
        assert_eq!(
            store.delete_thread(&doomed.id).unwrap(),
            DeleteOutcome::NotFound,
            "a deleted thread cannot be deleted twice"
        );
    }

    #[test]
    fn delete_thread_removes_side_chats_transitively_and_tolerates_cycles() {
        let store = BatonStore::memory().unwrap();
        let parent = thread_for_archive(&store, "parent");
        let child = thread_for_archive(&store, "child");
        let grandchild = thread_for_archive(&store, "grandchild");
        let elsewhere = thread_for_archive(&store, "elsewhere");
        let source = thread_for_archive(&store, "source");
        let kept_side = thread_for_archive(&store, "kept-side");
        store.mark_side_chat(&child.id, &parent.id).unwrap();
        store.mark_side_chat(&grandchild.id, &child.id).unwrap();
        // Corrupt cycle: parent is also recorded as a side chat of its own
        // grandchild. The deletion walk must still terminate.
        store.mark_side_chat(&parent.id, &grandchild.id).unwrap();
        store.mark_side_chat(&kept_side.id, &elsewhere.id).unwrap();

        let outcome = store.delete_thread(&parent.id).unwrap();
        let DeleteOutcome::Deleted { ids } = outcome else {
            panic!("expected deletion, got {outcome:?}");
        };
        assert_eq!(
            ids,
            vec![parent.id.clone(), child.id.clone(), grandchild.id.clone()]
        );
        assert!(store.get_thread(&elsewhere.id).unwrap().is_some());
        assert!(store.get_thread(&source.id).unwrap().is_some());
        assert!(store.get_thread(&kept_side.id).unwrap().is_some());
        assert_eq!(count_thread_rows(&store, "side_chats", &kept_side.id), 1);

        // Deleting a side chat leaves its source alone.
        assert_eq!(
            store.delete_thread(&kept_side.id).unwrap(),
            DeleteOutcome::Deleted {
                ids: vec![kept_side.id.clone()],
            }
        );
        assert!(store.get_thread(&elsewhere.id).unwrap().is_some());
    }

    #[test]
    fn delete_thread_refuses_open_work_but_purges_queued_messages() {
        let store = BatonStore::memory().unwrap();

        let queued = thread_for_archive(&store, "queued");
        store.enqueue_message(&queued.id, "later").unwrap();
        assert!(matches!(
            store.delete_thread(&queued.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));

        let running = thread_for_archive(&store, "running");
        store
            .start_turn_record(&running.id, 1, ProviderId::Codex, None)
            .unwrap();
        assert_eq!(
            store.delete_thread(&running.id).unwrap(),
            DeleteOutcome::OpenWork(ThreadOpenWork::Turn)
        );
        assert!(store.get_thread(&running.id).unwrap().is_some());
        store
            .finish_turn_record(&running.id, 1, crate::types::TurnPhase::Completed, None)
            .unwrap();
        assert!(matches!(
            store.delete_thread(&running.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));

        let rewind = thread_for_archive(&store, "rewind");
        store
            .db
            .execute(
                "INSERT INTO native_rewinds (thread_id, provider, turn, created_at) VALUES (?1, 'codex', 1, 'now')",
                params![rewind.id],
            )
            .unwrap();
        assert_eq!(
            store.delete_thread(&rewind.id).unwrap(),
            DeleteOutcome::OpenWork(ThreadOpenWork::NativeRewind)
        );
        store
            .db
            .execute(
                "DELETE FROM native_rewinds WHERE thread_id = ?",
                params![rewind.id],
            )
            .unwrap();
        assert!(matches!(
            store.delete_thread(&rewind.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));

        let orchestrated = thread_for_archive(&store, "orchestrated");
        store
            .db
            .execute(
                "INSERT INTO orchestration_runs (id, goal, coordinator_provider, coordinator_model, plan_json, status, created_at) VALUES ('run-1', 'goal', 'codex', 'gpt', '{}', 'running', 'now')",
                [],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO orchestration_tasks (id, run_id, title, provider, model, prompt, thread_id, status, created_at) VALUES ('task-1', 'run-1', 'task', 'codex', 'gpt', 'do it', ?1, 'running', 'now')",
                params![orchestrated.id],
            )
            .unwrap();
        assert_eq!(
            store.delete_thread(&orchestrated.id).unwrap(),
            DeleteOutcome::OpenWork(ThreadOpenWork::Orchestration)
        );
        store
            .db
            .execute(
                "UPDATE orchestration_runs SET status = 'completed' WHERE id = 'run-1'",
                [],
            )
            .unwrap();
        assert!(matches!(
            store.delete_thread(&orchestrated.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));
        let linked: Option<String> = store
            .db
            .query_row(
                "SELECT thread_id FROM orchestration_tasks WHERE id = 'task-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            linked.is_none(),
            "the task keeps history without a dangling thread link"
        );
        assert_eq!(
            store.delete_thread("missing").unwrap(),
            DeleteOutcome::NotFound
        );
    }

    fn delete_event(thread_id: &str) -> NewAuditEvent {
        crate::audit::event(
            crate::audit::TUI_ACTOR,
            "test-env",
            Some(thread_id),
            Some(thread_id),
            crate::audit::AuditAction::ThreadDelete,
            &serde_json::json!({"title": "doomed"}),
        )
        .unwrap()
    }

    #[test]
    fn delete_thread_with_audit_is_atomic() {
        let store = BatonStore::memory().unwrap();
        let doomed = thread_for_archive(&store, "doomed");
        let outcome = store
            .delete_thread_with_audit(&doomed.id, &delete_event(&doomed.id))
            .unwrap();
        assert!(matches!(outcome, DeleteOutcome::Deleted { .. }));
        let events = store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "thread.delete");
        assert_eq!(events[0].scope, "operate");
        assert_eq!(events[0].actor, crate::audit::TUI_ACTOR);
        assert_eq!(events[0].target.as_deref(), Some(doomed.id.as_str()));
        assert_eq!(events[0].thread_id.as_deref(), Some(doomed.id.as_str()));

        let busy = thread_for_archive(&store, "busy");
        store
            .start_turn_record(&busy.id, 1, ProviderId::Codex, None)
            .unwrap();
        assert_eq!(
            store
                .delete_thread_with_audit(&busy.id, &delete_event(&busy.id))
                .unwrap(),
            DeleteOutcome::OpenWork(ThreadOpenWork::Turn)
        );
        assert_eq!(
            store
                .delete_thread_with_audit("missing", &delete_event("missing"))
                .unwrap(),
            DeleteOutcome::NotFound
        );
        assert_eq!(
            store.list_audit_events(10).unwrap().len(),
            1,
            "a refused delete records no audit row"
        );
        assert!(store.get_thread(&busy.id).unwrap().is_some());
    }

    #[test]
    fn delete_thread_removes_checkpoint_refs_from_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(status.success());

        let store = BatonStore::memory().unwrap();
        let doomed = store
            .create_thread(NewThread {
                title: "doomed".to_string(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let kept = store
            .create_thread(NewThread {
                title: "kept".to_string(),
                cwd: root.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        crate::checkpoints::capture_checkpoint(root.path(), &doomed.id, 1).unwrap();
        let start = crate::checkpoints::checkpoint_start_ref(&doomed.id, 1);
        crate::checkpoints::capture_checkpoint_at(root.path(), &start, "start").unwrap();
        crate::checkpoints::capture_checkpoint(root.path(), &kept.id, 1).unwrap();

        assert!(matches!(
            store.delete_thread(&doomed.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));
        let refs = std::process::Command::new("git")
            .args([
                "for-each-ref",
                "--format=%(refname)",
                "refs/baton/checkpoints/",
            ])
            .current_dir(root.path())
            .output()
            .unwrap();
        let refs = String::from_utf8_lossy(&refs.stdout);
        assert!(!refs.contains(&doomed.id), "{refs}");
        assert!(refs.contains(&kept.id), "{refs}");
    }

    #[test]
    fn delete_thread_outside_a_repository_still_deletes() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "no-repo".to_string(),
                cwd: "/nonexistent/baton-delete-test/repo".to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        assert!(matches!(
            store.delete_thread(&thread.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));
        assert!(store.get_thread(&thread.id).unwrap().is_none());
    }

    #[test]
    fn delete_thread_retires_native_session_keys_from_discovery() {
        let store = BatonStore::memory().unwrap();
        let doomed = thread_for_archive(&store, "doomed");
        let kept = thread_for_archive(&store, "kept");
        store
            .upsert_provider_session(
                &doomed.id,
                ProviderId::Codex,
                "native-doomed",
                Some("gpt".into()),
                None,
            )
            .unwrap();
        store
            .upsert_provider_session(
                &kept.id,
                ProviderId::Codex,
                "native-kept",
                Some("gpt".into()),
                None,
            )
            .unwrap();

        assert!(matches!(
            store.delete_thread(&doomed.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));
        let keys = store.native_session_keys().unwrap();
        assert!(
            keys.contains(&(ProviderId::Codex, "native-doomed".to_string())),
            "the retired native session stays excluded from discovery"
        );
        assert!(keys.contains(&(ProviderId::Codex, "native-kept".to_string())));
        assert_eq!(
            count_thread_rows(&store, "provider_sessions", &doomed.id),
            0
        );
        let tombstones: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM deleted_native_sessions WHERE provider = 'codex' AND native_session_id = 'native-doomed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tombstones, 1);

        let imported = store
            .import_thread(
                NewThread {
                    title: "re-imported".to_string(),
                    cwd: "/work".to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                },
                "native-doomed",
                None,
                &[],
            )
            .unwrap();
        assert!(store.get_thread(&imported.id).unwrap().is_some());
        let tombstones: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM deleted_native_sessions WHERE provider = 'codex' AND native_session_id = 'native-doomed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            tombstones, 0,
            "an explicit import clears the retired marker"
        );
    }

    #[test]
    fn a_schema_37_store_gains_the_deleted_native_sessions_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            assert!(store.native_session_keys().unwrap().is_empty());
        }
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch("DROP TABLE deleted_native_sessions; PRAGMA user_version = 37;")
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert!(store.native_session_keys().unwrap().is_empty());
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn submit_refuses_a_deleted_thread_without_writing_rows() {
        let store = BatonStore::memory().unwrap();
        let doomed = thread_for_archive(&store, "doomed");
        assert!(matches!(
            store.delete_thread(&doomed.id).unwrap(),
            DeleteOutcome::Deleted { .. }
        ));
        let error = store
            .submit_turn(&doomed.id, ProviderId::Codex, None, "hello", false)
            .expect_err("a deleted thread cannot accept a turn");
        assert_eq!(error.downcast_ref::<ThreadMissing>(), Some(&ThreadMissing));
        assert_eq!(count_thread_rows(&store, "messages", &doomed.id), 0);
        assert_eq!(count_thread_rows(&store, "turns", &doomed.id), 0);

        let mut event = sample_audit_event("turn.submit");
        event.thread_id = Some(doomed.id.clone());
        let error = store
            .submit_turn_with_audit(
                &doomed.id,
                ProviderId::Codex,
                Default::default(),
                "hello",
                false,
                &event,
            )
            .expect_err("the audited submission refuses a deleted thread");
        assert_eq!(error.downcast_ref::<ThreadMissing>(), Some(&ThreadMissing));
        assert_eq!(count_thread_rows(&store, "messages", &doomed.id), 0);
        assert_eq!(count_thread_rows(&store, "turns", &doomed.id), 0);
        assert!(
            store.list_audit_events(10).unwrap().is_empty(),
            "a refused submission writes no audit row"
        );
    }

    #[test]
    fn plans_round_trip_per_provider() {
        let store = BatonStore::memory().unwrap();
        store
            .save_plan("thread-1", &stored_plan(ProviderId::Codex, "inspect"))
            .unwrap();
        store
            .save_plan("thread-1", &stored_plan(ProviderId::Claude, "review"))
            .unwrap();
        let plans = store.list_plans("thread-1").unwrap();
        assert_eq!(plans.len(), 2);
        assert_eq!(
            plans[0].provider,
            crate::types::ProviderKey::from(ProviderId::Claude)
        );
        assert_eq!(
            plans[1].provider,
            crate::types::ProviderKey::from(ProviderId::Codex)
        );
        assert_eq!(plans[1].entries[0].content, "inspect");
        assert_eq!(plans[1].entries[0].priority.as_deref(), Some("high"));
        assert_eq!(plans[1].explanation.as_deref(), Some("two steps"));
        assert_eq!(plans[1].plan_id.as_deref(), Some("plan-1"));
        assert_eq!(plans[1].turn_id.as_deref(), Some("turn-1"));
    }

    #[test]
    fn plan_documents_round_trip_through_the_store() {
        let store = BatonStore::memory().unwrap();
        let markdown = StoredPlan {
            provider: crate::types::ProviderKey::from(ProviderId::Antigravity),
            plan_id: Some("plan-markdown".into()),
            turn_id: None,
            entries: vec![crate::types::PlanEntry::markdown("# Ship it")],
            explanation: None,
        };
        store.save_plan("thread-1", &markdown).unwrap();
        let stored = store.list_plans("thread-1").unwrap().remove(0);
        assert_eq!(stored.entries[0].kind, crate::types::PlanKind::Markdown);
        assert_eq!(stored.entries[0].content, "# Ship it");

        let file = StoredPlan {
            provider: crate::types::ProviderKey::from(ProviderId::Antigravity),
            plan_id: Some("plan-file".into()),
            turn_id: None,
            entries: vec![crate::types::PlanEntry::file("file:///workspace/PLAN.md")],
            explanation: None,
        };
        store.save_plan("thread-1", &file).unwrap();
        let stored = store.list_plans("thread-1").unwrap().remove(0);
        assert_eq!(stored.entries[0].kind, crate::types::PlanKind::File);
        assert_eq!(
            stored.entries[0].uri.as_deref(),
            Some("file:///workspace/PLAN.md")
        );
    }

    #[test]
    fn saving_a_plan_replaces_the_same_provider() {
        let store = BatonStore::memory().unwrap();
        store
            .save_plan("thread-1", &stored_plan(ProviderId::Codex, "first"))
            .unwrap();
        store
            .save_plan("thread-1", &stored_plan(ProviderId::Codex, "second"))
            .unwrap();
        let plans = store.list_plans("thread-1").unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].entries[0].content, "second");
    }

    #[test]
    fn plans_are_scoped_and_removable() {
        let store = BatonStore::memory().unwrap();
        store
            .save_plan("thread-1", &stored_plan(ProviderId::Codex, "one"))
            .unwrap();
        store
            .save_plan("thread-2", &stored_plan(ProviderId::Codex, "two"))
            .unwrap();
        store
            .remove_plan(
                "thread-1",
                &crate::types::ProviderKey::from(ProviderId::Codex),
            )
            .unwrap();
        assert!(store.list_plans("thread-1").unwrap().is_empty());
        assert_eq!(store.list_plans("thread-2").unwrap().len(), 1);
        store.remove_plans_for_thread("thread-2").unwrap();
        assert!(store.list_plans("thread-2").unwrap().is_empty());
    }

    #[test]
    fn an_unknown_stored_plan_provider_keeps_its_name() {
        let store = BatonStore::memory().unwrap();
        store
            .save_plan("thread-1", &stored_plan(ProviderId::Codex, "known"))
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO plans (thread_id, provider, entries, updated_at) VALUES (?, ?, ?, ?)",
                params!["thread-1", "mystery", "[]", now_iso()],
            )
            .unwrap();
        let plans = store.list_plans("thread-1").unwrap();
        assert_eq!(plans.len(), 2, "a stored name is never dropped");
        let mystery = plans
            .iter()
            .find(|plan| plan.provider.as_str() == "mystery")
            .expect("the unknown provider row");
        assert_eq!(
            mystery.provider,
            crate::types::ProviderKey::from_stored("mystery"),
            "the stored name is kept verbatim"
        );
    }

    #[test]
    fn recent_files_upsert_and_order() {
        let store = BatonStore::memory().unwrap();
        store.record_recent_file("/p", "a.rs").unwrap();
        store.record_recent_file("/p", "b.rs").unwrap();
        store.record_recent_file("/p", "a.rs").unwrap();
        assert_eq!(
            store.list_recent_files("/p", 10).unwrap(),
            vec!["a.rs".to_string(), "b.rs".to_string()]
        );
    }

    #[test]
    fn recent_files_are_project_scoped() {
        let store = BatonStore::memory().unwrap();
        store.record_recent_file("/p", "a.rs").unwrap();
        store.record_recent_file("/q", "b.rs").unwrap();
        assert_eq!(
            store.list_recent_files("/p", 10).unwrap(),
            vec!["a.rs".to_string()]
        );
        assert_eq!(
            store.list_recent_files("/q", 10).unwrap(),
            vec!["b.rs".to_string()]
        );
    }

    #[test]
    fn recent_files_are_capped() {
        let store = BatonStore::memory().unwrap();
        for index in 0..(RECENT_FILE_LIMIT + 5) {
            store
                .record_recent_file("/p", &format!("f{index}.rs"))
                .unwrap();
        }
        let recent = store.list_recent_files("/p", 1000).unwrap();
        assert_eq!(recent.len(), RECENT_FILE_LIMIT);
        assert!(!recent.contains(&"f0.rs".to_string()));
        assert!(recent.contains(&format!("f{}.rs", RECENT_FILE_LIMIT + 4)));
    }

    #[test]
    fn missing_recent_projects_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let store = BatonStore::memory().unwrap();
        store
            .record_recent_file(project.to_str().unwrap(), "a.rs")
            .unwrap();
        assert_eq!(store.prune_missing_recent_projects().unwrap(), 0);
        std::fs::remove_dir(&project).unwrap();
        assert_eq!(store.prune_missing_recent_projects().unwrap(), 1);
        assert!(store
            .list_recent_files(project.to_str().unwrap(), 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn recent_files_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            store.record_recent_file("/p", "src/main.rs").unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(
            store.list_recent_files("/p", 10).unwrap(),
            vec!["src/main.rs".to_string()]
        );
    }

    #[test]
    fn pin_order_keys_advance_within_one_microsecond() {
        let base = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.006000Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = base + Duration::nanoseconds(789);
        assert_eq!(
            next_pin_order_key_from(now, Some(base)),
            "2026-01-02T03:04:05.006001Z"
        );
        let later = base + Duration::microseconds(2);
        assert_eq!(
            next_pin_order_key_from(later, Some(base)),
            "2026-01-02T03:04:05.006002Z"
        );
    }

    #[test]
    fn retryable_turns_keep_the_first_prompt_and_exclude_open_or_completed_rows() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "retry".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let first_prompt = "a".repeat(300);
        store
            .add_message(&thread.id, 1, "user", Some("claude"), None, &first_prompt)
            .unwrap();
        store
            .add_message(&thread.id, 1, "user", Some("claude"), None, "steer")
            .unwrap();
        let first_error = format!("first\n{}", "e".repeat(220));
        store
            .start_turn_record(&thread.id, 1, ProviderId::Claude, None)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, TurnPhase::Failed, Some(&first_error))
            .unwrap();
        store
            .add_message(&thread.id, 2, "user", Some("claude"), None, "done")
            .unwrap();
        store
            .start_turn_record(&thread.id, 2, ProviderId::Claude, None)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 2, TurnPhase::Completed, None)
            .unwrap();
        store
            .add_message(&thread.id, 3, "user", Some("claude"), None, "open")
            .unwrap();
        store
            .start_turn_record(&thread.id, 3, ProviderId::Claude, None)
            .unwrap();

        let rows = store.list_retryable_turns(&thread.id).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].turn, 1);
        assert_eq!(rows[0].provider.as_str(), "claude");
        assert_eq!(rows[0].phase, TurnPhase::Failed);
        assert_eq!(rows[0].error_preview.as_ref().unwrap().chars().count(), 160);
        assert!(rows[0]
            .error_preview
            .as_deref()
            .unwrap()
            .starts_with("first\n"));
        assert_eq!(rows[0].prompt_preview.chars().count(), 240);
        assert_eq!(rows[0].prompt_len, 300);
        assert_eq!(
            store
                .retry_prompt(&thread.id, 1, rows[0].message_id)
                .unwrap()
                .as_deref(),
            Some(first_prompt.as_str())
        );
        assert!(store
            .retry_prompt(&thread.id, 2, rows[0].message_id)
            .unwrap()
            .is_none());
        assert_eq!(
            store.thread_open_work(&thread.id).unwrap(),
            Some(ThreadOpenWork::Turn)
        );
        store
            .set_turn_phase(&thread.id, 3, TurnPhase::Queued)
            .unwrap();
        assert_eq!(
            store.thread_open_work(&thread.id).unwrap(),
            Some(ThreadOpenWork::Turn)
        );
        store
            .set_turn_phase(&thread.id, 3, TurnPhase::Settling)
            .unwrap();
        assert_eq!(
            store.thread_open_work(&thread.id).unwrap(),
            Some(ThreadOpenWork::Turn)
        );

        store
            .finish_turn_record(&thread.id, 3, TurnPhase::Completed, None)
            .unwrap();
        assert_eq!(store.thread_open_work(&thread.id).unwrap(), None);

        store
            .start_turn_record(&thread.id, 4, ProviderId::Claude, None)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 4, TurnPhase::Failed, Some("no prompt"))
            .unwrap();
        store
            .add_message(&thread.id, 5, "user", Some("claude"), None, "stopped")
            .unwrap();
        store
            .start_turn_record(&thread.id, 5, ProviderId::Claude, None)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 5, TurnPhase::Interrupted, None)
            .unwrap();
        assert!(!store.turn_has_user_message(&thread.id, 4).unwrap());
        assert!(store.turn_has_user_message(&thread.id, 5).unwrap());
        let rows = store.list_retryable_turns(&thread.id).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].turn, 1);

        store.enqueue_message(&thread.id, "queued").unwrap();
        assert_eq!(
            store.thread_open_work(&thread.id).unwrap(),
            Some(ThreadOpenWork::Queue)
        );
        store.clear_queued_messages(&thread.id).unwrap();
        assert_eq!(store.thread_open_work(&thread.id).unwrap(), None);

        store
            .set_native_rewind_pending(&thread.id, ProviderId::Codex, 2)
            .unwrap();
        assert_eq!(
            store.thread_open_work(&thread.id).unwrap(),
            Some(ThreadOpenWork::NativeRewind)
        );
        store.clear_native_rewind_pending(&thread.id).unwrap();
        assert_eq!(store.thread_open_work(&thread.id).unwrap(), None);

        store
            .db
            .execute(
                "INSERT INTO orchestration_runs (id, goal, coordinator_provider, coordinator_model, plan_json, status, created_at) VALUES ('run', 'goal', 'claude', 'm', '{}', 'running', 'now')",
                [],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO orchestration_tasks (id, run_id, title, provider, model, prompt, thread_id, status, created_at) VALUES ('task', 'run', 'title', 'claude', 'm', 'prompt', ?, 'queued', 'now')",
                params![thread.id],
            )
            .unwrap();
        assert_eq!(
            store.thread_open_work(&thread.id).unwrap(),
            Some(ThreadOpenWork::Orchestration)
        );
        store
            .db
            .execute(
                "UPDATE orchestration_runs SET status = 'completed' WHERE id = 'run'",
                [],
            )
            .unwrap();
        assert_eq!(store.thread_open_work(&thread.id).unwrap(), None);
    }

    #[test]
    fn two_file_stores_race_a_submit_and_only_one_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let thread_id = {
            let store = BatonStore::open(&path).unwrap();
            thread_for_archive(&store, "submit race").id
        };
        let first = BatonStore::open(&path).unwrap();
        let second = BatonStore::open(&path).unwrap();
        let first_thread_id = thread_id.clone();
        let (ready_sender, ready_receiver) = std::sync::mpsc::channel();
        let (release_sender, release_receiver) = std::sync::mpsc::channel();
        // Hold the first write transaction open across its open-work check and
        // insert. The second submit has to wait at the same lock, so this is a
        // deterministic contention test rather than a start-order race.
        let first_handle = std::thread::spawn(move || {
            let tx = first.write().unwrap();
            BatonStore::insert_turn_on(
                &tx,
                &first_thread_id,
                ProviderId::Codex,
                Default::default(),
                "first",
                false,
            )
            .unwrap();
            ready_sender.send(()).unwrap();
            release_receiver.recv().unwrap();
            tx.commit().unwrap();
        });
        ready_receiver.recv().unwrap();
        let second_thread_id = thread_id.clone();
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        let second_handle = std::thread::spawn(move || {
            done_sender
                .send(second.submit_turn(
                    &second_thread_id,
                    ProviderId::Codex,
                    None,
                    "second",
                    false,
                ))
                .unwrap();
        });
        assert!(
            done_receiver
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "the second submit must wait for the first write transaction"
        );
        release_sender.send(()).unwrap();
        let result = done_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            result
                .as_ref()
                .err()
                .and_then(|error| error.downcast_ref::<SubmitRefused>()),
            Some(&SubmitRefused(ThreadOpenWork::Turn))
        );
        first_handle.join().unwrap();
        second_handle.join().unwrap();
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(store.list_messages(&thread_id).unwrap().len(), 1);
        assert_eq!(store.list_turn_records(&thread_id).unwrap().len(), 1);
    }

    #[test]
    fn two_file_stores_race_the_audited_submit_and_only_one_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let thread_id = {
            let store = BatonStore::open(&path).unwrap();
            thread_for_archive(&store, "audited submit race").id
        };
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut event = sample_audit_event("turn.submit");
        event.thread_id = Some(thread_id.clone());
        let mut handles = Vec::new();
        for _ in 0..2 {
            let path = path.clone();
            let thread_id = thread_id.clone();
            let barrier = barrier.clone();
            let event = event.clone();
            handles.push(std::thread::spawn(move || {
                let store = BatonStore::open(&path).unwrap();
                barrier.wait();
                store.submit_turn_with_audit(
                    &thread_id,
                    ProviderId::Codex,
                    Default::default(),
                    "audited race",
                    false,
                    &event,
                )
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| {
                    result
                        .as_ref()
                        .err()
                        .and_then(|error| error.downcast_ref::<SubmitRefused>())
                        == Some(&SubmitRefused(ThreadOpenWork::Turn))
                })
                .count(),
            1
        );
        let store = BatonStore::open(&path).unwrap();
        assert_eq!(store.list_messages(&thread_id).unwrap().len(), 1);
        assert_eq!(store.list_turn_records(&thread_id).unwrap().len(), 1);
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn submit_turn_writes_the_message_and_owner_in_one_transaction() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "submit".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();

        let turn = store
            .submit_turn(&thread.id, ProviderId::Codex, Some("gpt"), "hello", false)
            .unwrap();
        assert_eq!(turn, 1);

        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "hello");
        let turn = store
            .get_turn_record(&thread.id, 1)
            .unwrap()
            .expect("turn exists");
        assert_eq!(turn.phase, TurnPhase::Running);
        assert_eq!(turn.owner_pid, Some(std::process::id()));
        assert_eq!(
            turn.owner_start,
            crate::process::process_start(std::process::id())
        );
    }

    #[test]
    fn an_answered_card_is_a_user_row_on_the_turn_that_asked() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "answer".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, Some("gpt"), "hello", false)
            .unwrap();
        let event = crate::audit::event(
            crate::audit::TUI_ACTOR,
            "installation",
            Some("question-1"),
            Some(&thread.id),
            crate::audit::AuditAction::QuestionAnswer,
            &serde_json::json!({"request_id": "question-1", "prompts": 1}),
        )
        .unwrap();

        store
            .add_question_answer_with_audit(&thread.id, "> Which?\n\nCI", &event)
            .unwrap();

        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].role, "user");
        assert_eq!(messages[1].turn, 1);
        assert_eq!(messages[1].provider.as_deref(), Some("codex"));
        assert_eq!(messages[1].model.as_deref(), Some("gpt"));
        assert_eq!(messages[1].text, "> Which?\n\nCI");
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);
    }

    #[test]
    fn an_answered_card_without_a_turn_row_takes_the_next_message_turn() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "answer".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("sonnet".into()),
            })
            .unwrap();
        let event = crate::audit::event(
            crate::audit::TUI_ACTOR,
            "installation",
            Some("question-1"),
            Some(&thread.id),
            crate::audit::AuditAction::QuestionAnswer,
            &serde_json::json!({"request_id": "question-1", "prompts": 1}),
        )
        .unwrap();

        store
            .add_question_answer_with_audit(&thread.id, "> Which?\n\nA", &event)
            .unwrap();

        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].turn, 1);
        assert_eq!(messages[0].provider.as_deref(), Some("claude"));
        assert_eq!(messages[0].model.as_deref(), Some("sonnet"));
    }

    #[test]
    fn submit_turn_rolls_back_when_the_turn_write_fails() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "atomic".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .db
            .execute_batch(
                "CREATE TRIGGER refuse_turn BEFORE INSERT ON turns BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();

        let error = store
            .submit_turn(&thread.id, ProviderId::Codex, None, "hello", false)
            .unwrap_err();
        assert!(error.to_string().contains("refused"), "{error}");
        assert!(store.list_messages(&thread.id).unwrap().is_empty());
        assert!(store.get_turn_record(&thread.id, 1).unwrap().is_none());
        assert_eq!(store.thread_open_work(&thread.id).unwrap(), None);
    }

    #[test]
    fn add_message_rolls_back_when_touching_the_thread_fails() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "atomic".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .db
            .execute_batch(
                "CREATE TRIGGER refuse_thread_touch BEFORE UPDATE ON threads BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();

        let error = store
            .add_message(
                &thread.id,
                1,
                "reasoning",
                Some("codex"),
                Some("m"),
                "thought",
            )
            .unwrap_err();
        assert!(error.to_string().contains("refused"), "{error}");
        assert!(
            store.list_messages(&thread.id).unwrap().is_empty(),
            "a failed thread touch must not leave the message behind"
        );
    }

    #[test]
    fn submit_turn_refuses_an_open_turn_without_adding_a_message() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "owner".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "first", false)
            .unwrap();

        let error = store
            .submit_turn(&thread.id, ProviderId::Codex, None, "second", false)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<SubmitRefused>(),
            Some(&SubmitRefused(ThreadOpenWork::Turn))
        );
        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "first");
    }

    #[test]
    fn submit_turn_can_drain_one_queued_message_but_not_skip_the_queue_guard() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "queue".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "first", false)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
            .unwrap();
        store.enqueue_message(&thread.id, "queued one").unwrap();
        store.enqueue_message(&thread.id, "queued two").unwrap();

        let error = store
            .submit_turn(&thread.id, ProviderId::Codex, None, "second", false)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<SubmitRefused>(),
            Some(&SubmitRefused(ThreadOpenWork::Queue))
        );
        assert_eq!(store.list_messages(&thread.id).unwrap().len(), 1);

        assert_eq!(
            store
                .submit_turn(&thread.id, ProviderId::Codex, None, "second", true)
                .unwrap(),
            2
        );
        assert_eq!(store.list_messages(&thread.id).unwrap().len(), 2);
        assert_eq!(store.list_queued_messages(&thread.id).unwrap().len(), 2);
    }

    #[test]
    fn submit_turn_refuses_a_pending_native_rewind() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "rewind".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_native_rewind_pending(&thread.id, ProviderId::Codex, 1)
            .unwrap();

        let error = store
            .submit_turn(&thread.id, ProviderId::Codex, None, "hello", false)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<SubmitRefused>(),
            Some(&SubmitRefused(ThreadOpenWork::NativeRewind))
        );
        assert!(store.list_messages(&thread.id).unwrap().is_empty());
    }

    #[test]
    fn reconcile_running_turns_keeps_a_live_owner() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "live owner".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();

        assert!(store
            .reconcile_running_turns(Some("/work"))
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .get_turn_record(&thread.id, 1)
                .unwrap()
                .expect("turn")
                .phase,
            TurnPhase::Running
        );
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_running_turns_settles_dead_ownerless_and_reused_rows() {
        let store = BatonStore::memory().unwrap();
        let mut ids = Vec::new();
        for title in ["dead", "ownerless", "reused"] {
            let thread = store
                .create_thread(NewThread {
                    title: title.into(),
                    cwd: "/work".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
                .unwrap();
            ids.push(thread.id);
        }
        store
            .db
            .execute(
                "UPDATE turns SET owner_pid = 0, owner_start = NULL WHERE thread_id = ?",
                params![ids[0]],
            )
            .unwrap();
        store
            .db
            .execute(
                "UPDATE turns SET owner_pid = NULL, owner_start = NULL WHERE thread_id = ?",
                params![ids[1]],
            )
            .unwrap();
        store
            .db
            .execute(
                "UPDATE turns SET owner_pid = ?, owner_start = 'not this process' WHERE thread_id = ?",
                params![std::process::id(), ids[2]],
            )
            .unwrap();

        assert_eq!(
            store.reconcile_running_turns(Some("/work")).unwrap().len(),
            3
        );
        for id in ids {
            assert_eq!(
                store.get_turn_record(&id, 1).unwrap().expect("turn").phase,
                TurnPhase::Unverified
            );
        }
    }

    #[test]
    fn reconcile_running_turns_without_a_project_covers_every_project() {
        let store = BatonStore::memory().unwrap();
        let mut ids = Vec::new();
        for (title, cwd) in [("one", "/one"), ("two", "/two")] {
            let thread = store
                .create_thread(NewThread {
                    title: title.into(),
                    cwd: cwd.into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
                .unwrap();
            store
                .db
                .execute(
                    "UPDATE turns SET owner_pid = 0, owner_start = NULL WHERE thread_id = ?",
                    params![thread.id],
                )
                .unwrap();
            ids.push(thread.id);
        }
        let live = store
            .create_thread(NewThread {
                title: "live".into(),
                cwd: "/live".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .start_turn_record(&live.id, 1, ProviderId::Codex, None)
            .unwrap();

        assert_eq!(store.reconcile_running_turns(None).unwrap().len(), 2);
        for id in ids {
            assert_eq!(
                store.get_turn_record(&id, 1).unwrap().expect("turn").phase,
                TurnPhase::Unverified
            );
        }
        assert_eq!(
            store
                .get_turn_record(&live.id, 1)
                .unwrap()
                .expect("turn")
                .phase,
            TurnPhase::Running
        );
    }

    #[test]
    fn every_threads_subagents_come_back_with_their_titles() {
        let store = BatonStore::memory().unwrap();
        let first = store
            .create_thread(NewThread {
                title: "first project".into(),
                cwd: "/one".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let second = store
            .create_thread(NewThread {
                title: "second project".into(),
                cwd: "/two".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_subagent(
                &first.id,
                1,
                "claude",
                Some("toolu_1"),
                "Explore",
                None,
                None,
                "done",
                "2026-01-01T00:00:00Z",
                None,
            )
            .unwrap();
        store
            .add_subagent(
                &second.id,
                1,
                "codex",
                Some("toolu_2"),
                "review",
                None,
                None,
                "done",
                "2026-01-01T00:01:00Z",
                None,
            )
            .unwrap();
        let rows = store.list_all_subagents(10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "second project", "newest row first");
        assert_eq!(rows[0].1.thread_id, second.id);
        assert_eq!(rows[0].1.name, "review");
        assert_eq!(rows[1].0, "first project");
        assert_eq!(rows[1].1.thread_id, first.id);
        let capped = store.list_all_subagents(1).unwrap();
        assert_eq!(capped.len(), 1);
        assert_eq!(capped[0].1.name, "review");
    }

    #[test]
    fn subagents_round_trip_in_order() {
        let store = BatonStore::memory().unwrap();
        let thread = store.draft_thread(NewThread {
            title: "subagents".into(),
            cwd: "/repo".into(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        });
        store
            .add_subagent(
                &thread.id,
                1,
                "claude",
                Some("toolu_1"),
                "Explore",
                Some("Find the parser"),
                None,
                "done",
                "2026-01-01T00:00:00Z",
                Some("2026-01-01T00:01:00Z"),
            )
            .unwrap();
        store
            .add_subagent(
                &thread.id,
                2,
                "codex",
                None,
                "review",
                None,
                Some("xhigh"),
                "unknown",
                "2026-01-01T00:02:00Z",
                None,
            )
            .unwrap();
        let rows = store.list_subagents(&thread.id).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "Explore");
        assert_eq!(rows[0].call_id.as_deref(), Some("toolu_1"));
        assert_eq!(rows[0].status, "done");
        assert_eq!(rows[0].detail.as_deref(), Some("Find the parser"));
        assert!(rows[0].effort.is_none(), "a row without effort stays unset");
        assert_eq!(rows[1].provider, "codex");
        assert_eq!(rows[1].effort.as_deref(), Some("xhigh"));
        assert_eq!(rows[1].status, "unknown");
        assert!(rows[1].finished_at.is_none());
    }

    #[test]
    fn upsert_subagent_updates_in_place_and_keeps_separate_runs() {
        let store = BatonStore::memory().unwrap();
        let thread = store.draft_thread(NewThread {
            title: "live subagents".into(),
            cwd: "/repo".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        });
        store
            .upsert_subagent(
                &thread.id,
                1,
                "codex",
                Some("call-1"),
                "Explore",
                Some("parser"),
                Some("medium"),
                "running",
                "2026-01-01T00:00:00Z",
                None,
            )
            .unwrap();
        store
            .upsert_subagent(
                &thread.id,
                1,
                "codex",
                Some("call-1"),
                "Explore",
                Some("parser"),
                Some("high"),
                "running",
                "2026-01-01T00:00:00Z",
                None,
            )
            .unwrap();
        let rows = store.list_subagents(&thread.id).unwrap();
        assert_eq!(rows.len(), 1, "a repeated start updates the same row");
        assert_eq!(rows[0].status, "running");
        assert_eq!(rows[0].effort.as_deref(), Some("high"));
        assert!(rows[0].finished_at.is_none());

        store
            .upsert_subagent(
                &thread.id,
                1,
                "codex",
                Some("call-1"),
                "Explore",
                Some("found the parser"),
                Some("xhigh"),
                "done",
                "2026-01-01T00:00:00Z",
                Some("2026-01-01T00:00:07Z"),
            )
            .unwrap();
        let rows = store.list_subagents(&thread.id).unwrap();
        assert_eq!(rows.len(), 1, "a completion settles the started row");
        assert_eq!(rows[0].status, "done");
        assert_eq!(rows[0].detail.as_deref(), Some("found the parser"));
        assert_eq!(rows[0].finished_at.as_deref(), Some("2026-01-01T00:00:07Z"));

        store
            .upsert_subagent(
                &thread.id,
                1,
                "codex",
                Some("call-1"),
                "Explore",
                None,
                None,
                "running",
                "2026-01-01T00:01:00Z",
                None,
            )
            .unwrap();
        store
            .upsert_subagent(
                &thread.id,
                1,
                "codex",
                None,
                "review",
                None,
                None,
                "running",
                "2026-01-01T00:02:00Z",
                None,
            )
            .unwrap();
        store
            .upsert_subagent(
                &thread.id,
                1,
                "codex",
                None,
                "review",
                Some("looked"),
                None,
                "unknown",
                "2026-01-01T00:02:00Z",
                None,
            )
            .unwrap();
        let rows = store.list_subagents(&thread.id).unwrap();
        assert_eq!(rows.len(), 3, "a fresh start stamp is a separate run");
        assert_eq!(rows[1].status, "running");
        assert_eq!(rows[2].name, "review");
        assert_eq!(rows[2].status, "unknown");
        assert_eq!(rows[2].detail.as_deref(), Some("looked"));
    }

    #[test]
    fn review_viewed_marks_round_trip_and_follow_the_fingerprint() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "review".into(),
                cwd: "/work".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        assert!(store
            .list_review_viewed(&thread.id, 1, "fp-1")
            .unwrap()
            .is_empty());
        store
            .set_review_viewed(&thread.id, 1, "src/b.rs", "fp-1", true)
            .unwrap();
        store
            .set_review_viewed(&thread.id, 1, "src/a.rs", "fp-1", true)
            .unwrap();
        assert_eq!(
            store.list_review_viewed(&thread.id, 1, "fp-1").unwrap(),
            vec!["src/a.rs".to_string(), "src/b.rs".to_string()]
        );
        assert!(store
            .list_review_viewed(&thread.id, 1, "fp-2")
            .unwrap()
            .is_empty());
        store
            .set_review_viewed(&thread.id, 1, "src/a.rs", "fp-1", false)
            .unwrap();
        assert_eq!(
            store.list_review_viewed(&thread.id, 1, "fp-1").unwrap(),
            vec!["src/b.rs".to_string()]
        );
        store
            .set_review_viewed(&thread.id, 1, "src/b.rs", "fp-2", true)
            .unwrap();
        assert_eq!(
            store.list_review_viewed(&thread.id, 1, "fp-2").unwrap(),
            vec!["src/b.rs".to_string()]
        );
        assert!(store
            .list_review_viewed(&thread.id, 1, "fp-1")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn messages_before_a_cursor_page_backwards_without_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let store = BatonStore::open(&dir.path().join("store.sqlite")).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "pages".into(),
                cwd: "/tmp/pages".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        for index in 0..5 {
            store
                .add_message(
                    &thread.id,
                    1,
                    "user",
                    Some("codex"),
                    None,
                    &format!("m{index}"),
                )
                .unwrap();
        }
        let all = store.list_messages(&thread.id).unwrap();
        let page = store
            .list_messages_before(&thread.id, all[3].id, 10)
            .unwrap();
        assert_eq!(
            page.iter().map(|row| row.text.as_str()).collect::<Vec<_>>(),
            vec!["m0", "m1", "m2"]
        );
        let capped = store
            .list_messages_before(&thread.id, all[3].id, 2)
            .unwrap();
        assert_eq!(
            capped
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>(),
            vec!["m1", "m2"]
        );
        assert!(store
            .list_messages_before(&thread.id, all[0].id, 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_goal_clock_starts_freezes_and_resumes_without_counting_pause() {
        let dir = tempfile::tempdir().unwrap();
        let store = BatonStore::open(&dir.path().join("store.sqlite")).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "clock".into(),
                cwd: "/tmp/clock".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();

        let started = store
            .set_thread_goal(&thread.id, Some("ship the parser"), false)
            .unwrap();
        let started_at = started
            .started_at
            .clone()
            .expect("a set goal starts its clock");
        assert!(started.paused_at.is_none());

        // A repeated call with the same goal and pause flag is idempotent.
        let again = store
            .set_thread_goal(&thread.id, Some("ship the parser"), false)
            .unwrap();
        assert_eq!(again, started);

        let paused = store
            .set_thread_goal(&thread.id, Some("ship the parser"), true)
            .unwrap();
        assert_eq!(paused.started_at.as_deref(), Some(started_at.as_str()));
        let paused_at = paused
            .paused_at
            .clone()
            .expect("pausing records its instant");

        // A repeat while paused keeps the same frozen instant.
        let paused_again = store
            .set_thread_goal(&thread.id, Some("ship the parser"), true)
            .unwrap();
        assert_eq!(paused_again, paused);

        // Elapsed time is measured to the pause instant, not to now.
        let elapsed = paused
            .elapsed_seconds(chrono::Utc::now() + chrono::Duration::hours(2))
            .unwrap();
        let paused_instant = chrono::DateTime::parse_from_rfc3339(&paused_at).unwrap();
        let start_instant = chrono::DateTime::parse_from_rfc3339(&started_at).unwrap();
        assert_eq!(
            elapsed,
            (paused_instant - start_instant).num_seconds().max(0)
        );

        // Resuming shifts the start forward by the paused span, so the elapsed
        // value at the resume instant does not jump by the pause duration.
        let before_resume = paused.elapsed_seconds(chrono::Utc::now()).unwrap();
        let resumed = store
            .set_thread_goal(&thread.id, Some("ship the parser"), false)
            .unwrap();
        assert!(resumed.paused_at.is_none());
        // Instants are millisecond-stamped, so a fast set and pause can share
        // one stamp; the start only ever moves forward.
        assert!(resumed.started_at.as_deref() >= Some(started_at.as_str()));
        let after_resume = resumed.elapsed_seconds(chrono::Utc::now()).unwrap();
        assert!((after_resume - before_resume).abs() <= 2);

        // A new objective restarts the clock and clears a paused instant.
        let replaced = store
            .set_thread_goal(&thread.id, Some("new objective"), false)
            .unwrap();
        assert!(replaced.paused_at.is_none());
        assert!(replaced.started_at >= resumed.started_at);
        assert!(
            replaced.elapsed_seconds(chrono::Utc::now()).unwrap_or(999) <= 1,
            "a new objective restarts the clock"
        );

        // Clearing drops the objective and the clock.
        let cleared = store.set_thread_goal(&thread.id, None, false).unwrap();
        assert_eq!(cleared, GoalClock::default());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert!(stored.goal.is_none());
        assert!(stored.goal_started_at.is_none());
        assert!(stored.goal_paused_at.is_none());
    }

    #[test]
    fn provider_goal_statuses_freeze_the_clock_and_count_as_changes() {
        use crate::types::GoalStatus;
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "statuses".into(),
                cwd: "/tmp/statuses".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let event = |goal: Option<&str>, paused: bool| {
            crate::audit::event(
                crate::audit::TUI_ACTOR,
                "test-env",
                Some(&thread.id),
                Some(&thread.id),
                crate::audit::AuditAction::ThreadGoal,
                &serde_json::json!({ "goal": goal, "paused": paused }),
            )
        };

        let active = store
            .set_thread_goal_status(&thread.id, Some("ship it"), GoalStatus::Active)
            .unwrap();
        let started_at = active
            .started_at
            .clone()
            .expect("a set goal starts its clock");
        assert!(active.paused_at.is_none());

        let update = store
            .set_thread_goal_status_with_audit(
                &thread.id,
                Some("ship it"),
                GoalStatus::Active,
                event,
            )
            .unwrap();
        assert!(!update.changed, "the same status is not a change");
        assert_eq!(update.clock, active);
        assert_eq!(update.checks, 0);

        let mut frozen_at: Option<String> = None;
        for status in [
            GoalStatus::Paused,
            GoalStatus::Blocked,
            GoalStatus::UsageLimited,
            GoalStatus::BudgetLimited,
            GoalStatus::Complete,
        ] {
            let update = store
                .set_thread_goal_status_with_audit(&thread.id, Some("ship it"), status, event)
                .unwrap();
            assert!(
                update.changed,
                "{status} with the same objective is a change"
            );
            assert_eq!(
                update.clock.started_at.as_deref(),
                Some(started_at.as_str())
            );
            let instant = update
                .clock
                .paused_at
                .clone()
                .expect("a frozen status freezes the clock");
            match &frozen_at {
                Some(previous) => {
                    assert_eq!(
                        &instant, previous,
                        "a frozen clock keeps its instant: {status}"
                    )
                }
                None => frozen_at = Some(instant),
            }
            let stored = store.get_thread(&thread.id).unwrap().unwrap();
            assert_eq!(stored.goal_status, status);
            assert_eq!(
                stored.goal_paused,
                status == GoalStatus::Paused,
                "only paused sets the legacy boolean"
            );
        }
        assert_eq!(
            store
                .list_audit_events(20)
                .unwrap()
                .iter()
                .filter(|row| row.action == "thread.goal")
                .count(),
            5,
            "one audit row per real status transition"
        );

        // Returning to active shifts the start past the frozen span and clears
        // the frozen instant.
        let resumed = store
            .set_thread_goal_status(&thread.id, Some("ship it"), GoalStatus::Active)
            .unwrap();
        assert!(resumed.paused_at.is_none());
        assert!(resumed.started_at.is_some());

        // Clearing from a frozen status also resets the stored status.
        let cleared = store
            .set_thread_goal_status(&thread.id, None, GoalStatus::Complete)
            .unwrap();
        assert_eq!(cleared, GoalClock::default());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert!(stored.goal.is_none());
        assert_eq!(stored.goal_status, GoalStatus::Active);
        assert!(!stored.goal_paused);
    }

    #[test]
    fn a_goal_check_counts_only_for_the_current_objective() {
        use crate::types::GoalStatus;
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "checks".into(),
                cwd: "/tmp/checks".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_goal_status(&thread.id, Some("ship the parser"), GoalStatus::Active)
            .unwrap();

        // A check for another objective is ignored entirely.
        assert!(!store
            .record_thread_goal_check(&thread.id, "ship the compiler", "still working")
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_checks, 0);
        assert!(stored.goal_last_check.is_none());

        // A matching check counts once and remembers the reason.
        assert!(store
            .record_thread_goal_check(&thread.id, "ship the parser", "  tests are still failing  ")
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_checks, 1);
        assert_eq!(
            stored.goal_last_check.as_deref(),
            Some("tests are still failing")
        );
        assert_eq!(stored.goal_status, GoalStatus::Active);

        // The newest reason replaces the previous one and the count grows.
        assert!(store
            .record_thread_goal_check(&thread.id, "ship the parser", "coverage is below target")
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_checks, 2);
        assert_eq!(
            stored.goal_last_check.as_deref(),
            Some("coverage is below target")
        );

        // A status change keeps the count, and a check keeps the status.
        store
            .set_thread_goal_status(&thread.id, Some("ship the parser"), GoalStatus::Blocked)
            .unwrap();
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_checks, 2);
        assert_eq!(
            stored.goal_last_check.as_deref(),
            Some("coverage is below target")
        );
        assert!(store
            .record_thread_goal_check(&thread.id, "ship the parser", "blocked on review")
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_status, GoalStatus::Blocked);
        assert_eq!(stored.goal_checks, 3);

        // A completed goal reopens as active on the next matching check.
        store
            .set_thread_goal_status(&thread.id, Some("ship the parser"), GoalStatus::Complete)
            .unwrap();
        assert!(store
            .record_thread_goal_check(&thread.id, "ship the parser", "one more fix")
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_status, GoalStatus::Active);
        assert_eq!(stored.goal_checks, 4);
        assert_eq!(stored.goal_last_check.as_deref(), Some("one more fix"));
        assert!(!stored.goal_paused);
        assert!(stored.goal_paused_at.is_none());

        // A blank reason is not a check.
        assert!(!store
            .record_thread_goal_check(&thread.id, "ship the parser", "   ")
            .unwrap());
        assert_eq!(
            store.get_thread(&thread.id).unwrap().unwrap().goal_checks,
            4
        );

        // A new objective resets the count and the last check.
        store
            .set_thread_goal_status(&thread.id, Some("write the docs"), GoalStatus::Active)
            .unwrap();
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_checks, 0);
        assert!(stored.goal_last_check.is_none());
        assert!(!store
            .record_thread_goal_check(&thread.id, "ship the parser", "stale objective")
            .unwrap());

        // A fork copies the count and latest reason independently.
        assert!(store
            .record_thread_goal_check(&thread.id, "write the docs", "drafted")
            .unwrap());
        let fork = store.fork_thread(&thread.id, "checks fork").unwrap();
        assert_eq!(fork.goal_checks, 1);
        assert_eq!(fork.goal_last_check.as_deref(), Some("drafted"));
        assert!(store
            .record_thread_goal_check(&fork.id, "write the docs", "reviewed")
            .unwrap());
        assert_eq!(
            store.get_thread(&thread.id).unwrap().unwrap().goal_checks,
            1
        );
        assert_eq!(store.get_thread(&fork.id).unwrap().unwrap().goal_checks, 2);

        // Clearing resets both fields and drops later checks.
        store
            .set_thread_goal_status(&thread.id, None, GoalStatus::Active)
            .unwrap();
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal_checks, 0);
        assert!(stored.goal_last_check.is_none());
        assert!(!store
            .record_thread_goal_check(&thread.id, "write the docs", "after clear")
            .unwrap());
    }

    #[test]
    fn a_goal_check_accepts_orca_shortened_label() {
        use crate::types::GoalStatus;
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "short".into(),
                cwd: "/tmp/short".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let goal = "objective ".repeat(60);
        assert_eq!(goal.encode_utf16().count(), 600);
        store
            .set_thread_goal_status(&thread.id, Some(&goal), GoalStatus::Active)
            .unwrap();
        let prefix: String = goal.chars().take(500).collect();
        let label = format!("{prefix}… [+100 chars]");

        // A wrong removed-code-unit count, a wrong prefix, and a bare prefix are ignored.
        assert!(!store
            .record_thread_goal_check(&thread.id, &format!("{prefix}… [+1 chars]"), "wrong count")
            .unwrap());
        let other_prefix = "x".repeat(500);
        assert!(!store
            .record_thread_goal_check(
                &thread.id,
                &format!("{other_prefix}… [+100 chars]"),
                "wrong prefix"
            )
            .unwrap());
        assert!(!store
            .record_thread_goal_check(&thread.id, &prefix, "prefix only")
            .unwrap());
        assert!(store
            .record_thread_goal_check(&thread.id, &label, "still active")
            .unwrap());
        assert_eq!(
            store.get_thread(&thread.id).unwrap().unwrap().goal_checks,
            1
        );

        // Orca counts UTF-16 code units, so a slice that would split a surrogate
        // pair stops before the emoji and reports the remainder in code units.
        let emoji_goal = format!("{}😀{}", "a".repeat(499), "b".repeat(10));
        assert_eq!(emoji_goal.encode_utf16().count(), 511);
        let emoji_thread = store
            .create_thread(NewThread {
                title: "emoji".into(),
                cwd: "/tmp/emoji".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_goal_status(&emoji_thread.id, Some(&emoji_goal), GoalStatus::Active)
            .unwrap();
        let emoji_label = format!("{}… [+12 chars]", "a".repeat(499));
        assert!(store
            .record_thread_goal_check(&emoji_thread.id, &emoji_label, "still active")
            .unwrap());
        assert_eq!(
            store
                .get_thread(&emoji_thread.id)
                .unwrap()
                .unwrap()
                .goal_checks,
            1
        );
    }

    #[test]
    fn a_goal_check_reason_is_sanitized_and_bounded() {
        use crate::types::GoalStatus;
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "reason".into(),
                cwd: "/tmp/reason".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_goal_status(&thread.id, Some("ship it"), GoalStatus::Active)
            .unwrap();
        let long = "x".repeat(crate::store::MAX_GOAL_CHECK_REASON_CHARS + 50);
        assert!(store
            .record_thread_goal_check(&thread.id, "ship it", &long)
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(
            stored.goal_last_check.as_deref().unwrap().chars().count(),
            crate::store::MAX_GOAL_CHECK_REASON_CHARS
        );
        assert!(store
            .record_thread_goal_check(&thread.id, "ship it", "bad \u{1b}[31mred\u{1b}[0m")
            .unwrap());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert!(!stored
            .goal_last_check
            .as_deref()
            .unwrap()
            .contains('\u{1b}'));
    }

    #[test]
    fn reopening_a_schema_38_store_backfills_goal_status_from_goal_paused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        {
            let store = BatonStore::open(&path).unwrap();
            let paused = store
                .create_thread(NewThread {
                    title: "paused".into(),
                    cwd: "/tmp/paused".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            let active = store
                .create_thread(NewThread {
                    title: "active".into(),
                    cwd: "/tmp/active".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .set_thread_goal(&paused.id, Some("paused goal"), true)
                .unwrap();
            store
                .set_thread_goal(&active.id, Some("active goal"), false)
                .unwrap();
            store
                .db
                .execute_batch(
                    "ALTER TABLE threads DROP COLUMN goal_status; PRAGMA user_version = 38;",
                )
                .unwrap();
        }
        let store = BatonStore::open(&path).unwrap();
        let paused = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|row| row.title == "paused")
            .unwrap();
        assert_eq!(paused.goal_status, GoalStatus::Paused);
        assert!(paused.goal_paused);
        let active = store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .find(|row| row.title == "active")
            .unwrap();
        assert_eq!(active.goal_status, GoalStatus::Active);
    }

    #[test]
    fn an_interrupted_goal_status_upgrade_repairs_paused_rows_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let thread_id = {
            let store = BatonStore::open(&path).unwrap();
            let thread = store
                .create_thread(NewThread {
                    title: "interrupted".into(),
                    cwd: "/tmp/interrupted".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .set_thread_goal(&thread.id, Some("paused goal"), true)
                .unwrap();
            // What a crash between the ALTER and the backfill leaves behind:
            // the column exists with the active default and goal_paused is set.
            store
                .db
                .execute_batch(
                    "UPDATE threads SET goal_status = 'active'; PRAGMA user_version = 38;",
                )
                .unwrap();
            thread.id
        };
        let store = BatonStore::open(&path).unwrap();
        let thread = store.get_thread(&thread_id).unwrap().unwrap();
        assert_eq!(thread.goal_status, GoalStatus::Paused);
        assert!(thread.goal_paused);
    }

    #[test]
    fn a_goal_change_and_its_audit_row_commit_or_roll_back_together() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "goal audit".into(),
                cwd: "/tmp/goal-audit".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let event = |goal: Option<&str>, paused: bool| {
            crate::audit::event(
                crate::audit::TUI_ACTOR,
                "test-env",
                Some(&thread.id),
                Some(&thread.id),
                crate::audit::AuditAction::ThreadGoal,
                &serde_json::json!({ "goal": goal, "paused": paused }),
            )
        };

        let update = store
            .set_thread_goal_with_audit(&thread.id, Some("ship it"), false, event)
            .unwrap();
        assert!(update.changed);
        assert!(update.clock.started_at.is_some());
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(stored.goal.as_deref(), Some("ship it"));
        assert_eq!(
            store
                .list_audit_events(10)
                .unwrap()
                .iter()
                .filter(|row| row.action == "thread.goal")
                .count(),
            1
        );

        // Repeating the same state writes no audit row.
        let again = store
            .set_thread_goal_with_audit(&thread.id, Some("ship it"), false, event)
            .unwrap();
        assert!(!again.changed);
        assert_eq!(again.clock.started_at, update.clock.started_at);
        assert_eq!(
            store
                .list_audit_events(10)
                .unwrap()
                .iter()
                .filter(|row| row.action == "thread.goal")
                .count(),
            1
        );

        // A failed audit insert rolls the goal update back.
        let error = store
            .set_thread_goal_with_audit(&thread.id, Some("new goal"), false, |_, _| {
                anyhow::bail!("audit insert refused")
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("audit insert refused"), "{error}");
        let stored = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(
            stored.goal.as_deref(),
            Some("ship it"),
            "a failed audit insert must roll the goal update back"
        );
        assert_eq!(
            store
                .list_audit_events(10)
                .unwrap()
                .iter()
                .filter(|row| row.action == "thread.goal")
                .count(),
            1
        );
    }

    #[test]
    fn a_legacy_multiline_goal_can_still_pause_and_clear() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "legacy goal".into(),
                cwd: "/tmp/legacy-goal".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .write_execute(
                "UPDATE threads SET goal = ?, goal_paused = 0, goal_started_at = ? WHERE id = ?",
                params!["old\nmultiline", "2026-12-25T00:00:00.000Z", thread.id],
            )
            .unwrap();
        let paused = store
            .set_thread_goal(&thread.id, Some("old\nmultiline"), true)
            .unwrap();
        assert!(paused.paused_at.is_some());
        let cleared = store.set_thread_goal(&thread.id, None, false).unwrap();
        assert_eq!(cleared, GoalClock::default());
    }

    #[test]
    fn goal_changes_refuse_internal_newlines() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "goal lines".into(),
                cwd: "/tmp/goal-lines".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        for goal in ["two\nlines", "two\rlines"] {
            let error = store
                .set_thread_goal(&thread.id, Some(goal), false)
                .unwrap_err()
                .to_string();
            assert!(error.contains("single line"), "{error}");
            assert!(store
                .get_thread(&thread.id)
                .unwrap()
                .unwrap()
                .goal
                .is_none());
        }
    }

    #[test]
    fn provider_session_codex_binding_round_trips_and_legacy_rows_are_base() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "binding".into(),
                cwd: "/tmp".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .upsert_provider_session(&thread.id, ProviderId::Codex, "legacy", None, None)
            .unwrap();
        let legacy = store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(legacy.codex_profile, None);
        assert_eq!(legacy.codex_profile_digest, None);

        store
            .upsert_provider_session_with_binding(
                &thread.id,
                ProviderId::Codex,
                "bound",
                Some("gpt-6.4".into()),
                None,
                Some("work"),
                Some("litellm-ergo"),
                Some("b90a7eabd017798e"),
            )
            .unwrap();
        let bound = store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(bound.native_session_id, "bound");
        assert_eq!(bound.profile.as_deref(), Some("work"));
        assert_eq!(bound.codex_profile.as_deref(), Some("litellm-ergo"));
        assert_eq!(
            bound.codex_profile_digest.as_deref(),
            Some("b90a7eabd017798e")
        );
        let listed = store.list_provider_sessions(&thread.id).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].codex_profile.as_deref(), Some("litellm-ergo"));

        // Updating the same native session keeps its coverage, while a fresh
        // native session starts at covered_turn 0 so a retry after a binding
        // change still carries the handoff.
        store
            .mark_provider_session_covered(&thread.id, ProviderId::Codex, 3)
            .unwrap();
        store
            .upsert_provider_session_with_binding(
                &thread.id,
                ProviderId::Codex,
                "bound",
                None,
                None,
                Some("work"),
                Some("litellm-ergo"),
                Some("b90a7eabd017798e"),
            )
            .unwrap();
        assert_eq!(
            store
                .get_provider_session(&thread.id, ProviderId::Codex)
                .unwrap()
                .unwrap()
                .covered_turn,
            3
        );
        store
            .upsert_provider_session_with_binding(
                &thread.id,
                ProviderId::Codex,
                "fresh",
                None,
                None,
                Some("work"),
                Some("litellm-ergo"),
                Some("b90a7eabd017798e"),
            )
            .unwrap();
        let fresh = store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(fresh.native_session_id, "fresh");
        assert_eq!(fresh.covered_turn, 0);

        // Clearing the profile columns writes NULL, which a base config matches.
        store
            .upsert_provider_session_with_binding(
                &thread.id,
                ProviderId::Codex,
                "bound",
                None,
                None,
                Some("work"),
                None,
                None,
            )
            .unwrap();
        let base = store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(base.codex_profile, None);
        assert_eq!(base.codex_profile_digest, None);
    }

    #[test]
    fn profile_state_is_tagged_by_codex_profile_digest() {
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown_for(
                ProviderId::Codex,
                "work",
                Some("b90a7eabd017798e"),
                "2026-12-30T00:00:00Z",
            )
            .unwrap();
        let cooldowns = store.list_profile_cooldowns().unwrap();
        assert_eq!(cooldowns.len(), 1);
        assert_eq!(
            cooldowns[0].codex_profile_digest.as_deref(),
            Some("b90a7eabd017798e")
        );

        store
            .mark_profile_signed_out_for(ProviderId::Codex, "work", Some("b90a7eabd017798e"))
            .unwrap();
        let sign_outs = store.list_profile_sign_outs().unwrap();
        assert_eq!(sign_outs.len(), 1);
        assert_eq!(
            sign_outs[0].codex_profile_digest.as_deref(),
            Some("b90a7eabd017798e")
        );

        let info = crate::types::RateLimitInfo {
            plan_type: Some("plus".into()),
            primary: None,
            secondary: None,
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            local_usage: None,
            reset_credits: None,
            reported_at: "2026-12-24T03:00:00Z".into(),
        };
        store
            .save_rate_limits_for(
                ProviderId::Codex,
                Some("work"),
                Some("b90a7eabd017798e"),
                &info,
            )
            .unwrap();
        let matching = store
            .load_rate_limits_matching(|_| {
                Some(RateLimitBinding::new(
                    Some("work"),
                    Some("b90a7eabd017798e"),
                ))
            })
            .unwrap();
        assert!(matching.contains_key(&ProviderId::Codex));
        let stale = store
            .load_rate_limits_matching(|_| {
                Some(RateLimitBinding::new(
                    Some("work"),
                    Some("0123456789abcdef"),
                ))
            })
            .unwrap();
        assert!(!stale.contains_key(&ProviderId::Codex));
        let other_profile = store
            .load_rate_limits_matching(|_| {
                Some(RateLimitBinding::new(
                    Some("personal"),
                    Some("b90a7eabd017798e"),
                ))
            })
            .unwrap();
        assert!(
            !other_profile.contains_key(&ProviderId::Codex),
            "another profile with the same digest never matches"
        );
        assert!(
            !store
                .load_rate_limits()
                .unwrap()
                .contains_key(&ProviderId::Codex),
            "an untagged read does not match a tagged snapshot"
        );
    }

    #[test]
    fn a_cooldown_from_another_digest_is_replaced_not_extended() {
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown_for(
                ProviderId::Codex,
                "work",
                Some("digest-a"),
                "2026-12-30T18:00:00Z",
            )
            .unwrap();
        // Same digest keeps the later instant.
        store
            .set_profile_cooldown_for(
                ProviderId::Codex,
                "work",
                Some("digest-a"),
                "2026-12-29T00:00:00Z",
            )
            .unwrap();
        assert_eq!(
            store
                .get_profile_cooldown_for(ProviderId::Codex, "work", Some("digest-a"))
                .unwrap()
                .as_deref(),
            Some("2026-12-30T18:00:00Z")
        );
        // A different digest replaces the row instead of inheriting the old reset.
        store
            .set_profile_cooldown_for(
                ProviderId::Codex,
                "work",
                Some("digest-b"),
                "2026-12-29T00:00:00Z",
            )
            .unwrap();
        assert_eq!(
            store
                .get_profile_cooldown_for(ProviderId::Codex, "work", Some("digest-b"))
                .unwrap()
                .as_deref(),
            Some("2026-12-29T00:00:00Z")
        );
        assert_eq!(
            store
                .get_profile_cooldown_for(ProviderId::Codex, "work", Some("digest-a"))
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_digest_scoped_clear_leaves_another_binding_cooldown() {
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown_for(
                ProviderId::Codex,
                "work",
                Some("digest-a"),
                "2026-12-30T18:00:00Z",
            )
            .unwrap();
        let row = store
            .get_profile_cooldown_row_for(ProviderId::Codex, "work", Some("digest-a"))
            .unwrap()
            .unwrap();
        assert_eq!(row.until, "2026-12-30T18:00:00Z");
        assert!(!row.updated_at.is_empty());
        assert_eq!(row.codex_profile_digest.as_deref(), Some("digest-a"));
        assert!(store
            .get_profile_cooldown_row_for(ProviderId::Codex, "work", Some("digest-b"))
            .unwrap()
            .is_none());

        store
            .clear_profile_cooldown_for(ProviderId::Codex, "work", Some("digest-b"))
            .unwrap();
        assert!(store
            .get_profile_cooldown_row_for(ProviderId::Codex, "work", Some("digest-a"))
            .unwrap()
            .is_some());
        store
            .clear_profile_cooldown_for(ProviderId::Codex, "work", Some("digest-a"))
            .unwrap();
        assert!(store
            .get_profile_cooldown_row_for(ProviderId::Codex, "work", Some("digest-a"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn open_turn_started_at_prefers_the_running_turn_and_clears_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "clocked".into(),
                cwd: dir.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        assert_eq!(store.open_turn_started_at(&thread.id).unwrap(), None);
        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "first", false)
            .unwrap();
        let first = store.get_turn_record(&thread.id, 1).unwrap().unwrap();
        assert_eq!(
            store.open_turn_started_at(&thread.id).unwrap(),
            Some(first.started_at.clone())
        );
        store
            .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
            .unwrap();
        assert_eq!(store.open_turn_started_at(&thread.id).unwrap(), None);

        store
            .submit_turn(&thread.id, ProviderId::Codex, None, "second", false)
            .unwrap();
        store
            .set_turn_phase(&thread.id, 2, TurnPhase::Queued)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        store
            .start_turn_record_with_profile(&thread.id, 3, ProviderId::Codex, None, None)
            .unwrap();
        let queued = store.get_turn_record(&thread.id, 2).unwrap().unwrap();
        let running = store.get_turn_record(&thread.id, 3).unwrap().unwrap();
        assert_ne!(queued.started_at, running.started_at);
        assert_eq!(
            store.open_turn_started_at(&thread.id).unwrap(),
            Some(running.started_at.clone())
        );
        store
            .finish_turn_record(&thread.id, 3, TurnPhase::Completed, None)
            .unwrap();
        assert_eq!(
            store.open_turn_started_at(&thread.id).unwrap(),
            Some(queued.started_at.clone())
        );
        store
            .finish_turn_record(&thread.id, 2, TurnPhase::Interrupted, None)
            .unwrap();
        assert_eq!(store.open_turn_started_at(&thread.id).unwrap(), None);
    }

    #[test]
    fn keep_orchestration_task_open_persists_and_audits_once() {
        let store = BatonStore::memory().unwrap();
        store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-keep-open",
                "keep worker open",
                ProviderId::Codex,
                "gpt-6.2-sol",
                None,
                "{}",
                false,
            ))
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-keep-open",
                run_id: "run-keep-open",
                position: 0,
                title: "tax-rules",
                provider: &ProviderId::Codex.into(),
                model: "gpt-6.2-sol",
                prompt: "check EU VAT",
                worktree_path: None,
                branch: None,
                commit_sha: None,
                thread_id: None,
                status: "completed",
                text: Some("done"),
                error: None,
                created_at: "2026-12-25T12:00:00.000Z",
                finished_at: Some("2026-12-25T12:00:30.000Z"),
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        assert!(
            !store
                .get_orchestration_task("task-keep-open")
                .unwrap()
                .unwrap()
                .keep_open
        );

        let mut event = sample_audit_event("worker.keep_open");
        event.scope = "operate".into();
        let first = store
            .keep_orchestration_task_open_with_audit("task-keep-open", &event)
            .unwrap();
        assert!(matches!(first, Some((true, Some(_)))));
        assert!(
            store
                .get_orchestration_task("task-keep-open")
                .unwrap()
                .unwrap()
                .keep_open
        );
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        let second = store
            .keep_orchestration_task_open_with_audit("task-keep-open", &event)
            .unwrap();
        assert_eq!(second, Some((false, None)));
        assert_eq!(store.list_audit_events(10).unwrap().len(), 1);

        let missing = store
            .keep_orchestration_task_open_with_audit("task-missing", &event)
            .unwrap();
        assert!(missing.is_none());
    }
}
