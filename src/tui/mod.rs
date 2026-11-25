use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::{execute, terminal};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Terminal;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

use crate::adapters::{AdapterLifecycle, TurnEvent};
use crate::checkpoints::{diff_checkpoint_against_worktree, restore_checkpoint};
use crate::config::{describe_auth, load_config_file_strict, resolve_config, save_config_file};
use crate::handoff::git_branch_label;
use crate::inbox::{self, InboxItem};
use crate::orchestrate::{self, IntegrateReport, OrchestrationProgress, RunReport, ShipReport};
use crate::runtime::{ensure_persisted, EngineCommand, EngineEvent};
use crate::store::{BatonStore, MessageRow, NewThread, PinMoveOutcome, ThreadOpenWork, ThreadRow};
use crate::sync;
use crate::types::{
    normalize_reasoning_effort, ApprovalDecision, PermissionMode, ProviderId, SessionMode,
    TurnPhase,
};
use crate::usage::{cache_hit_rate, format_token_count, format_usage_line, sum_usage};

pub mod viewport;

mod diff_render;
mod markdown;

use viewport::wrapped_rows;

const COLORS: ColorConstants = ColorConstants {
    accent: Color::Rgb(240, 198, 116),
    secondary: Color::Rgb(196, 181, 253),
    text: Color::Rgb(229, 231, 235),
    muted: Color::Rgb(148, 163, 184),
    border: Color::Rgb(59, 68, 80),
    user_bg: Color::Rgb(48, 54, 61),
    code_bg: Color::Rgb(30, 36, 46),
    success: Color::Rgb(134, 239, 172),
    error: Color::Rgb(252, 165, 165),
    warning: Color::Rgb(251, 191, 36),
    selection_bg: Color::Rgb(62, 80, 120),
};

struct ColorConstants {
    accent: Color,
    secondary: Color,
    text: Color,
    muted: Color,
    border: Color,
    user_bg: Color,
    code_bg: Color,
    success: Color,
    error: Color,
    warning: Color,
    selection_bg: Color,
}

const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const LOGO_ROWS: [&str; 6] = [
    "██████╗  █████╗ █████████╗  ██████╗ ███╗   ██╗",
    "██╔══██╗██╔══██╗╚══██╔══╝ ██╔═══██╗████╗  ██║",
    "██████╔╝███████║   ██║    ██║   ██║██╔██╗ ██║",
    "██╔══██╗██╔══██║   ██║    ██║   ██║██║╚██╗██║",
    "██████╔╝██║  ██║   ██║    ╚██████╔╝██║ ╚████║",
    "╚═════╝ ╚═╝  ╚═╝   ╚═╝     ╚═════╝ ╚═╝  ╚═══╝",
];

const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "show common paths or every command"),
    (
        "/switch",
        "switch to a single harness: /switch <provider> [model]",
    ),
    ("/model", "set model for this thread"),
    (
        "/effort",
        "set reasoning effort: /effort opens a picker or takes low|medium|high|xhigh|max|default",
    ),
    (
        "/mode",
        "permission mode: default|acceptEdits|bypassPermissions|plan",
    ),
    ("/auth", "billing mode: /auth <provider> <subscription|api>"),
    (
        "/roles",
        "inspect orchestrator, planner, implementor, and reviewer roles",
    ),
    ("/new", "start a new thread"),
    ("/fork", "branch this conversation into a new thread"),
    (
        "/worktree",
        "fork this conversation into an isolated git worktree",
    ),
    (
        "/task",
        "start a GitHub issue in a new worktree; /task <number> or no argument to pick",
    ),
    ("/threads", "list threads in this directory"),
    ("/pin", "pin, unpin, or move a pinned thread"),
    ("/inbox", "all threads that need attention"),
    ("/open", "open a thread by id prefix"),
    (
        "/files",
        "pick a project file and insert its path, optionally with :line",
    ),
    ("/grep", "search project contents and insert path:line"),
    ("/usage", "token usage and cache hit rate"),
    ("/checkpoints", "list checkpoints for this thread"),
    ("/review", "review the latest turn diff with line notes"),
    ("/diff", "diff a checkpoint against the working tree"),
    ("/rewind", "rewind to a previous message"),
    ("/retry", "retry a failed or unverified turn as a new turn"),
    ("/goal", "set a multi-turn objective the agent works toward"),
    ("/memory", "edit user, project, rule, and auto-memory files"),
    ("/find", "search the conversation"),
    (
        "/multi",
        "same prompt to multiple providers; --worktrees isolates them",
    ),
    (
        "/orchestrate",
        "orchestrate mode or one-off: /orchestrate [on|off] [goal]",
    ),
    ("/runs", "list or reopen orchestration runs"),
    (
        "/activity",
        "inspect every turn, its tool calls, diff, and usage",
    ),
    (
        "/commands",
        "deep dive into every command this thread ran; /commands <turn>",
    ),
    (
        "/agents",
        "list the subagent tool calls this thread started",
    ),
    ("/queue", "show or clear queued follow-ups"),
    ("/turns", "list durable turn phases"),
    (
        "/status",
        "show thread phase, goal, queue, and adapter states",
    ),
    ("/git", "inspect, commit, or push the repository"),
    ("/compact", "compact the conversation to free context"),
    ("/context", "show context usage"),
    ("/init", "create a CLAUDE.md memory file"),
    ("/export", "export the conversation"),
    (
        "/settings",
        "configure global preferences and inspect harness settings",
    ),
    ("/mcp", "manage MCP servers and sync across harnesses"),
    ("/skills", "list skills across harnesses"),
    ("/copy", "copy the latest assistant reply to the clipboard"),
    ("/clear", "clear panels and notices"),
    ("/quit", "exit baton"),
    ("/exit", "exit baton; alias for /quit"),
];

const HELP_VIEW_ROWS: usize = 15;

fn help_all_text() -> String {
    let mut help = SLASH_COMMANDS
        .iter()
        .map(|(name, description)| format!("{name:<14} {description}"))
        .collect::<Vec<_>>()
        .join("\n");
    help.push_str(
        "\n\nshift+enter or alt+enter: newline · left/right/home/end: edit · up/down: history or scroll · esc: clear · drag transcript to copy",
    );
    help.push_str(
        "\npaste a multi-line prompt: it stays in the composer · typing during a turn steers it · enter on an empty composer sends the next queued message",
    );
    help
}

/// The full help is built once; every frame only slices it.
fn help_lines() -> &'static [String] {
    static LINES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LINES.get_or_init(|| help_all_text().lines().map(str::to_string).collect())
}

const EFFORT_VALUES: [&str; 6] = ["default", "low", "medium", "high", "xhigh", "max"];
const PERMISSION_MODE_VALUES: [&str; 4] = ["default", "acceptEdits", "bypassPermissions", "plan"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct CommandSuggestion {
    insert: String,
    description: String,
    /// Set for a composer token such as an `@` file mention. Accepting the
    /// suggestion replaces that range instead of the whole prompt.
    replace: Option<(usize, usize)>,
}

type SuggestionCacheKey = (
    String,
    String,
    ProviderId,
    Option<String>,
    usize,
    usize,
    bool,
);

const HELP_SUMMARY: &str = "\
Type what you want to do. Baton picks a harness.

Common
  /switch <provider> [model]  use one harness
  /model                      choose a model
  /files [--ignored] [query][:line]  insert a project path or path:line
  /grep [flags] <query>       insert a content match as path:line
  /new                        start a new thread
  /threads                    list threads here
  /pin                        pin or unpin; /pin move <id> up or down
  /inbox                      failed, unverified, needs-input, or queued work
  /status                     what is happening now
  /git                        inspect, commit, or push
  /activity                   every turn, tool call, diff, and usage
  /commands                   every command this thread ran
  /memory                     memory files and auto-memory
  /effort                     reasoning effort picker
  /orchestrate [on|off] [goal]  split work across harnesses
  /runs                       orchestration history
  /review                     line notes on the latest diff
  /rewind                     go back to a previous message
  /retry                      retry a failed or unverified turn
  /quit                       exit

/help all  every command · shift+enter newline · up/down history";

#[derive(Debug, Clone)]
struct RunChoice {
    id: String,
    label: String,
}

struct ReplyChoice {
    /// Position from the end, so 1 is the newest reply.
    position: usize,
    text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RetryChoice {
    turn: i64,
    phase: TurnPhase,
    provider: crate::types::ProviderKey,
    model: Option<String>,
    error_preview: Option<String>,
    message_id: i64,
    prompt_preview: String,
    prompt_len: usize,
    same_provider: bool,
    current_provider: crate::types::ProviderKey,
    current_provider_id: ProviderId,
    current_model: Option<String>,
    effective_model: String,
    permission_mode: PermissionMode,
    native_session_id: Option<String>,
    session_covered_turn: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThreadPickerAction {
    Open,
    Pin,
}

#[derive(Clone, Debug)]
struct ThreadChoice {
    full_id: String,
    title: String,
    status: String,
    pinned: bool,
}

fn thread_choice(thread: ThreadRow, latest_phase: Option<TurnPhase>) -> ThreadChoice {
    let status = short_thread_status(latest_phase).to_string();
    ThreadChoice {
        full_id: thread.id,
        title: thread.title,
        status,
        pinned: thread.pinned,
    }
}

fn project_thread_choices(state: &TuiState, store: &Arc<Mutex<BatonStore>>) -> Vec<ThreadChoice> {
    let guard = store.lock().unwrap();
    let threads = guard
        .list_threads_for_path_display(std::path::Path::new(&state.thread.cwd))
        .unwrap_or_default();
    let ids = threads
        .iter()
        .map(|thread| thread.id.clone())
        .collect::<Vec<_>>();
    let phases = guard.latest_turn_phases(&ids).unwrap_or_default();
    threads
        .into_iter()
        .map(|thread| {
            let phase = phases.get(&thread.id).copied();
            thread_choice(thread, phase)
        })
        .collect()
}

fn all_thread_choices(store: &Arc<Mutex<BatonStore>>) -> Vec<ThreadChoice> {
    let guard = store.lock().unwrap();
    let threads = guard.list_threads_display(None).unwrap_or_default();
    let ids = threads
        .iter()
        .map(|thread| thread.id.clone())
        .collect::<Vec<_>>();
    let phases = guard.latest_turn_phases(&ids).unwrap_or_default();
    threads
        .into_iter()
        .map(|thread| {
            let phase = phases.get(&thread.id).copied();
            thread_choice(thread, phase)
        })
        .collect()
}

fn short_thread_status(phase: Option<TurnPhase>) -> &'static str {
    match phase {
        None => "new",
        Some(TurnPhase::Queued) => "queued",
        Some(TurnPhase::Running) => "working",
        Some(TurnPhase::Settling) => "finishing",
        Some(TurnPhase::Completed) => "ready",
        Some(TurnPhase::Failed) => "failed",
        Some(TurnPhase::Interrupted) => "stopped",
        Some(TurnPhase::Unverified) => "check",
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ToolLine {
    id: Option<String>,
    label: String,
    status: ToolStatus,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ToolStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone)]
struct AgentEntry {
    id: Option<String>,
    label: String,
    status: String,
    turn: i64,
    live: bool,
}

#[derive(Debug, Clone)]
struct ReviewNote {
    id: i64,
    path: String,
    line: usize,
    added: bool,
    body: String,
}

struct ReviewState {
    turn: i64,
    fingerprint: String,
    rows: Vec<diff_render::DiffRowRef>,
    selected: usize,
    notes: Vec<ReviewNote>,
    note_input: Option<String>,
}

struct ActivityView {
    rows: Vec<crate::activity::ActivityRow>,
    selected: usize,
    expanded: bool,
}

struct ApprovalState {
    thread_id: String,
    summary: String,
    respond: tokio::sync::oneshot::Sender<ApprovalDecision>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MultiStatus {
    Queued,
    Running,
    Done,
    Failed,
}

struct MultiChild {
    thread_id: String,
    provider: ProviderId,
    status: MultiStatus,
    reply: String,
    error: Option<String>,
}

struct MultiView {
    prompt: String,
    selected: usize,
    children: Vec<MultiChild>,
}

struct OrchestrationPreview {
    goal: String,
    plan: orchestrate::Plan,
    coordinator: ProviderId,
    coordinator_model: String,
    dirty_source: bool,
}

enum OrchestrationEvent {
    Done(Box<RunReport>),
    Failed(String),
    Preview(Box<OrchestrationPreview>),
    PreviewFailed(String),
    Progress(OrchestrationProgress),
    Integrated(Box<IntegrateReport>),
    IntegrateFailed(String),
    Shipped(Box<ShipReport>),
    ShipFailed(String),
    Reviewed(Box<RunReport>),
    ReviewFailed(String),
}

enum GrepPickerEvent {
    Loaded {
        request: u64,
        base_query: String,
        case_sensitive: bool,
        word: bool,
        regex: bool,
        result: Result<crate::grep::ContentListing, String>,
    },
}

enum FilesPickerEvent {
    Loaded {
        request: u64,
        base_query: String,
        result: Result<crate::files::FileListing, String>,
    },
}

enum IssuePickerEvent {
    Loaded {
        request: u64,
        result: Result<crate::tasks::IssueList, String>,
    },
}

enum FileRefEvent {
    Loaded {
        root: String,
        request: u64,
        result: Result<Vec<String>, String>,
    },
}

#[derive(Default)]
struct FileRefCache {
    root: Option<String>,
    entries: Vec<String>,
    loading: bool,
    request: u64,
    error: Option<String>,
}

enum NativeRewindEvent {
    Done {
        turn: i64,
        text: String,
        provider_retry_skipped: bool,
    },
    Failed(String),
}

struct OrchestrationWorkerView {
    index: usize,
    title: String,
    provider: ProviderId,
    model: String,
    status: String,
    worktree: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Clone)]
struct InputRow {
    screen_y: u16,
    screen_x_start: u16,
    char_start: usize,
    line_len: usize,
    scroll: usize,
}

/// The transcript's current rendered window, used to map mouse rows back to
/// absolute transcript lines for selection and copy.
struct TranscriptViewport {
    area: Rect,
    content_top: u16,
    content_start: usize,
    content_rows: usize,
    total: usize,
    plain: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TranscriptPoint {
    line: usize,
    column: usize,
}

enum Overlay {
    None,
    Help {
        scroll: usize,
    },
    RewindPicker {
        selected: usize,
        native: bool,
    },
    RetryPicker {
        selected: usize,
        choices: Vec<RetryChoice>,
    },
    CodeConfirm {
        turn: i64,
        git_ref: String,
    },
    SwitchPicker {
        selected: usize,
    },
    ModelPicker {
        provider: ProviderId,
        models: Vec<String>,
        selected: usize,
        filter: String,
        /// True when the picker came from `/switch`, which also returns the
        /// thread to a single harness. `/model` only changes the model.
        switch_mode: bool,
    },
    SettingsPicker {
        provider: ProviderId,
        categories: Vec<SettingsCategory>,
        category_index: usize,
        value_index: usize,
    },
    McpPicker {
        selected: usize,
    },
    SkillsPicker {
        selected: usize,
        skills: Vec<(String, String)>,
    },
    MemoryPicker {
        selected: usize,
        listing: Box<crate::memory_files::MemoryListing>,
    },
    GitPicker {
        selected: usize,
        status: Box<crate::git_workflow::GitStatus>,
        blocked: Option<String>,
    },
    GitStatus {
        status: Box<crate::git_workflow::GitStatus>,
        scroll: usize,
    },
    GitConfirm {
        plan: Box<crate::git_workflow::CommitPlan>,
        scroll: usize,
    },
    GitPushPicker {
        selected: usize,
        targets: Vec<crate::git_workflow::PushTarget>,
    },
    GitPushConfirm {
        plan: Box<crate::git_workflow::PushPlan>,
    },
    GitChecks {
        report: Box<crate::git_workflow::PullRequestChecks>,
        scroll: usize,
    },
    GitPrConfirm {
        plan: Box<crate::git_workflow::PullRequestPlan>,
        scroll: usize,
    },
    GitReviewPicker {
        selected: usize,
    },
    GitReviewConfirm {
        plan: Box<crate::git_workflow::PrReviewPlan>,
        scroll: usize,
    },
    GitMergePicker {
        selected: usize,
    },
    GitMergeConfirm {
        plan: Box<crate::git_workflow::PrMergePlan>,
    },
    CopyPicker {
        selected: usize,
        replies: Vec<ReplyChoice>,
    },
    RunPicker {
        selected: usize,
        runs: Vec<RunChoice>,
    },
    ModePicker {
        selected: usize,
    },
    AuthPicker {
        selected: usize,
    },
    AuthProviderPicker {
        provider: ProviderId,
        selected: usize,
    },
    OrchestratePicker {
        selected: usize,
    },
    GoalPicker {
        selected: usize,
    },
    QueuePicker {
        selected: usize,
        clear_armed: bool,
    },
    RolesPicker {
        selected: usize,
        roles: Vec<crate::roles::RoleSpec>,
    },
    ThreadPicker {
        selected: usize,
        threads: Vec<ThreadChoice>,
        action: ThreadPickerAction,
    },
    InboxPicker {
        selected: usize,
        items: Vec<InboxItem>,
    },
    GrepPicker {
        selected: usize,
        query: String,
        matches: Vec<crate::grep::ContentMatch>,
        filtered: Vec<usize>,
        base_query: String,
        case_sensitive: bool,
        word: bool,
        regex: bool,
        truncated: bool,
        loading: bool,
        request: u64,
    },
    FilesPicker {
        selected: usize,
        query: String,
        entries: Vec<String>,
        /// Indices into `entries` that match `query`, recomputed on edits.
        filtered: Vec<usize>,
        /// Query used to load `entries`, shown in the heading.
        base_query: String,
        /// Optional 1-based line appended to the inserted path.
        line: Option<u64>,
        /// Line supplied on the `/files` command, restored when the live filter clears.
        command_line: Option<u64>,
        /// Recently picked paths, newest first.
        recent: Vec<String>,
        truncated: bool,
        loading: bool,
        request: u64,
    },
    IssuePicker {
        selected: usize,
        issues: Vec<crate::tasks::Issue>,
        root: Option<std::path::PathBuf>,
        repo: String,
        loading: bool,
        error: Option<String>,
    },
    CheckpointPicker {
        selected: usize,
        checkpoints: Vec<(i64, String)>,
    },
    DirtyConfirm {
        goal: String,
        max_tasks: usize,
        plan_file: Option<String>,
    },
    OrchestrationPreview {
        preview: Box<OrchestrationPreview>,
    },
    CommandList {
        selected: usize,
        expanded: bool,
        turn: Option<i64>,
    },
    AgentsPicker {
        selected: usize,
        entries: Vec<AgentEntry>,
    },
    EffortPicker {
        selected: usize,
    },
    HandoffPreview {
        pending: Box<HandoffPrompt>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsAction {
    DefaultMode,
    Bell,
    ReadOnly,
}

#[derive(Debug, Clone)]
struct SettingsCategory {
    label: String,
    values: Vec<String>,
    current: usize,
    action: SettingsAction,
}

struct HandoffPrompt {
    prompt: String,
    payload: String,
    unseen: usize,
    provider: ProviderId,
}

struct PendingEditorOpen {
    command: crate::files::EditorCommand,
    label: String,
}

const FILES_PICKER_LIMIT: usize = crate::files::MAX_FILES;
const FILE_REF_LIMIT: usize = crate::files::MAX_FILES;
const FILE_REF_SUGGESTIONS: usize = 8;
const GREP_PICKER_LIMIT: usize = 200;

const PROVIDERS: [ProviderId; 6] = [
    ProviderId::Claude,
    ProviderId::Codex,
    ProviderId::Cursor,
    ProviderId::Grok,
    ProviderId::OpenCode,
    ProviderId::Antigravity,
];

pub struct TuiState {
    /// Terminal bell on turn end, opt-in through config.json.
    bell_enabled: bool,
    bell: crate::notify::BellLimiter,
    store: Arc<Mutex<BatonStore>>,
    prompt_history: Vec<String>,
    prompt_history_index: Option<usize>,
    queued_messages: Vec<String>,
    goal: Option<String>,
    goal_paused: bool,
    custom_commands: Vec<(String, String)>,
    home: std::path::PathBuf,
    memory_environment: crate::memory_files::MemoryEnvironment,
    thread: ThreadRow,
    adapter_lifecycles: std::collections::HashMap<ProviderId, AdapterLifecycle>,
    history: Vec<MessageRow>,
    input: String,
    input_cursor: usize,
    input_layout: std::cell::RefCell<Vec<InputRow>>,
    suggestion_cache: std::cell::RefCell<Option<(SuggestionCacheKey, Vec<CommandSuggestion>)>>,
    git_pr_scroll_max: std::cell::Cell<usize>,
    running: bool,
    queued_provider: Option<ProviderId>,
    streaming_text: String,
    tool_lines: Vec<ToolLine>,
    live_subagents: Vec<AgentEntry>,
    overlay: Overlay,
    approvals: Vec<ApprovalState>,
    review: Option<ReviewState>,
    activity: Option<ActivityView>,
    multi: Option<MultiView>,
    notice: Option<String>,
    diff_output: Option<String>,
    diff_cache: std::cell::RefCell<diff_render::DiffCache>,
    markdown_cache: std::cell::RefCell<markdown::MarkdownCache>,
    permission_mode: PermissionMode,
    scroll_offset: usize,
    esc_primed: bool,
    exit_armed: Option<Instant>,
    branch_label: Option<String>,
    quit: bool,
    suggestion_index: usize,
    selection_anchor: Option<usize>,
    selection: Option<(usize, usize)>,
    input_origin: std::cell::Cell<(u16, u16)>,
    transcript_view: std::cell::RefCell<Option<TranscriptViewport>>,
    transcript_selection: std::cell::Cell<Option<(TranscriptPoint, TranscriptPoint)>>,
    transcript_anchor: std::cell::Cell<Option<TranscriptPoint>>,
    transcript_total: std::cell::Cell<usize>,
    model_request_id: u64,
    banner_cache: std::cell::RefCell<Option<(String, Vec<Line<'static>>)>>,
    orchestration_pending: bool,
    orchestration_cancel: Arc<AtomicBool>,
    orchestration_cancelling: bool,
    orchestration_workers: Vec<OrchestrationWorkerView>,
    orchestration_report: Option<RunReport>,
    orchestration_scroll: usize,
    orchestration_selected: usize,
    orchestration_integrating: bool,
    orchestration_confirm_integrate: bool,
    orchestration_integrate_report: Option<IntegrateReport>,
    orchestration_shipping: bool,
    orchestration_confirm_ship: bool,
    orchestration_ship_report: Option<ShipReport>,
    orchestration_reviewing: bool,
    orchestration_confirm_review: bool,
    auto_review: bool,
    orchestration_sender: std::sync::mpsc::Sender<OrchestrationEvent>,
    native_rewind_sender: std::sync::mpsc::Sender<NativeRewindEvent>,
    native_rewind_running: bool,
    files_picker_sender: std::sync::mpsc::Sender<FilesPickerEvent>,
    files_picker_receiver: std::sync::mpsc::Receiver<FilesPickerEvent>,
    files_picker_request: u64,
    files_picker_include_ignored: bool,
    file_ref_sender: std::sync::mpsc::Sender<FileRefEvent>,
    file_ref_receiver: std::sync::mpsc::Receiver<FileRefEvent>,
    file_ref: FileRefCache,
    issue_picker_sender: std::sync::mpsc::Sender<IssuePickerEvent>,
    issue_picker_receiver: std::sync::mpsc::Receiver<IssuePickerEvent>,
    issue_request: u64,
    pending_editor_open: Option<PendingEditorOpen>,
    grep_picker_sender: std::sync::mpsc::Sender<GrepPickerEvent>,
    grep_picker_receiver: std::sync::mpsc::Receiver<GrepPickerEvent>,
    grep_picker_request: u64,
}

pub fn run_tui(
    store: Arc<Mutex<BatonStore>>,
    home: std::path::PathBuf,
    thread: ThreadRow,
    adapter_lifecycles: std::collections::HashMap<ProviderId, AdapterLifecycle>,
    engine_command_sender: tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    engine_event_receiver: std::sync::mpsc::Receiver<EngineEvent>,
    turn_event_receiver: std::sync::mpsc::Receiver<(String, TurnEvent)>,
    initial_prompt: Option<String>,
    permission_override: Option<PermissionMode>,
) -> Result<()> {
    let history = store.lock().unwrap().list_messages(&thread.id)?;
    let queued_messages = store
        .lock()
        .unwrap()
        .list_queued_messages(&thread.id)
        .unwrap_or_default();
    let prompt_history = store
        .lock()
        .unwrap()
        .list_prompt_history(&thread.cwd)
        .unwrap_or_default();
    let branch_label = git_branch_label(std::path::Path::new(&thread.cwd));
    let permission_mode = permission_override.unwrap_or(thread.permission_mode);
    let goal = thread.goal.clone();
    let goal_paused = thread.goal_paused;
    let reconciled = store
        .lock()
        .unwrap()
        .reconcile_running_turns(Some(thread.cwd.as_str()))
        .unwrap_or_default();
    let recovered_runs =
        orchestrate::reconcile_abandoned_runs(&store.lock().unwrap()).unwrap_or_default();

    let custom_commands = discover_custom_commands(&thread.cwd);
    let (orchestration_sender, orchestration_receiver) = std::sync::mpsc::channel();
    let (native_rewind_sender, native_rewind_receiver) = std::sync::mpsc::channel();
    let (files_picker_sender, files_picker_receiver) = std::sync::mpsc::channel();
    let (file_ref_sender, file_ref_receiver) = std::sync::mpsc::channel();
    let (issue_picker_sender, issue_picker_receiver) = std::sync::mpsc::channel();
    let (grep_picker_sender, grep_picker_receiver) = std::sync::mpsc::channel();
    let bell_enabled = crate::config::notifications(&home).bell;
    let mut state = TuiState {
        bell_enabled,
        bell: crate::notify::BellLimiter::new(),
        store: store.clone(),
        prompt_history,
        prompt_history_index: None,
        queued_messages,
        goal,
        goal_paused,
        custom_commands,
        home,
        memory_environment: crate::memory_files::MemoryEnvironment::from_env(),
        thread,
        adapter_lifecycles,
        history,
        input: String::new(),
        input_cursor: 0,
        input_layout: std::cell::RefCell::new(Vec::new()),
        suggestion_cache: std::cell::RefCell::new(None),
        git_pr_scroll_max: std::cell::Cell::new(0),
        running: false,
        queued_provider: None,
        streaming_text: String::new(),
        tool_lines: Vec::new(),
        live_subagents: Vec::new(),
        overlay: Overlay::None,
        approvals: Vec::new(),
        review: None,
        activity: None,
        multi: None,
        notice: None,
        diff_output: None,
        diff_cache: std::cell::RefCell::new(diff_render::DiffCache::default()),
        markdown_cache: std::cell::RefCell::new(markdown::MarkdownCache::default()),
        permission_mode,
        scroll_offset: 0,
        esc_primed: false,
        exit_armed: None,
        branch_label,
        quit: false,
        suggestion_index: 0,
        selection_anchor: None,
        selection: None,
        input_origin: std::cell::Cell::new((0, 0)),
        transcript_view: std::cell::RefCell::new(None),
        transcript_selection: std::cell::Cell::new(None),
        transcript_anchor: std::cell::Cell::new(None),
        transcript_total: std::cell::Cell::new(0),
        model_request_id: 0,
        banner_cache: std::cell::RefCell::new(None),
        orchestration_pending: false,
        orchestration_cancel: Arc::new(AtomicBool::new(false)),
        orchestration_cancelling: false,
        orchestration_workers: Vec::new(),
        orchestration_report: None,
        orchestration_scroll: 0,
        orchestration_selected: 0,
        orchestration_integrating: false,
        orchestration_confirm_integrate: false,
        orchestration_integrate_report: None,
        orchestration_shipping: false,
        orchestration_confirm_ship: false,
        orchestration_ship_report: None,
        orchestration_reviewing: false,
        orchestration_confirm_review: false,
        auto_review: true,
        orchestration_sender,
        native_rewind_sender,
        native_rewind_running: false,
        files_picker_sender,
        files_picker_receiver,
        files_picker_request: 0,
        files_picker_include_ignored: false,
        file_ref_sender,
        file_ref_receiver,
        file_ref: FileRefCache::default(),
        issue_picker_sender,
        issue_picker_receiver,
        issue_request: 0,
        pending_editor_open: None,
        grep_picker_sender,
        grep_picker_receiver,
        grep_picker_request: 0,
    };

    let mut startup_notes = Vec::new();
    let recent_threads = {
        let guard = store.lock().unwrap();
        let is_new = guard.get_thread(&state.thread.id).ok().flatten().is_none();
        recent_thread_notice(
            &guard,
            &state.thread.cwd,
            &state.thread.id,
            is_new,
            initial_prompt.is_some(),
        )
    };
    if let Some(notice) = recent_threads {
        startup_notes.push(notice);
    }
    if let Some(run) = recovered_runs.last() {
        startup_notes.push(format!(
            "recovered abandoned orchestration {} ({})",
            &run.run_id[..8.min(run.run_id.len())],
            run.status
        ));
    }
    if !reconciled.is_empty() {
        let turns = reconciled
            .iter()
            .map(|row| row.turn.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        startup_notes.push(format!(
            "previous turn(s) {turns} did not finish and were marked unverified"
        ));
    }
    if !startup_notes.is_empty() {
        state.notice = Some(startup_notes.join("\n"));
    }

    if let Some(prompt) = initial_prompt {
        let thread_id = state.thread.id.clone();
        let result = {
            let guard = store.lock().unwrap();
            ensure_persisted(&guard, &mut state.thread)
        };
        if result.is_ok() {
            {
                let guard = store.lock().unwrap();
                let _ = guard.set_thread_permission_mode(&thread_id, state.permission_mode);
                let _ = guard.set_thread_goal(&thread_id, state.goal.as_deref(), state.goal_paused);
            }
            dispatch_message(&mut state, &store, &engine_command_sender, prompt, false);
        }
    }

    terminal::enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    execute!(
        stdout,
        terminal::EnterAlternateScreen,
        crossterm::cursor::Hide,
        crossterm::event::EnableMouseCapture,
        crossterm::event::EnableBracketedPaste
    )?;
    // Let terminals report Shift+Enter distinctly from Enter. Unsupported
    // terminals ignore this and keep the Alt+Enter fallback.
    let _ = execute!(
        std::io::stdout(),
        crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        )
    );
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut spinner_frame = 0usize;
    while !state.quit {
        while let Ok((event_thread, event)) = turn_event_receiver.try_recv() {
            apply_turn_event_for_thread(&mut state, event_thread, event);
        }
        while let Ok(event) = engine_event_receiver.try_recv() {
            apply_engine_event(&mut state, &store, event, &engine_command_sender);
        }
        while let Ok(event) = orchestration_receiver.try_recv() {
            apply_orchestration_event(&mut state, event);
        }
        while let Ok(event) = native_rewind_receiver.try_recv() {
            apply_native_rewind_event(&mut state, &store, event);
        }
        let mut files_events = Vec::new();
        while let Ok(event) = state.files_picker_receiver.try_recv() {
            files_events.push(event);
        }
        for event in files_events {
            apply_files_picker_event(&mut state, event);
        }
        while let Ok(event) = state.file_ref_receiver.try_recv() {
            apply_file_ref_event(&mut state, event);
        }
        while let Ok(event) = state.issue_picker_receiver.try_recv() {
            apply_issue_picker_event(&mut state, event);
        }
        let mut grep_events = Vec::new();
        while let Ok(event) = state.grep_picker_receiver.try_recv() {
            grep_events.push(event);
        }
        for event in grep_events {
            apply_grep_picker_event(&mut state, event);
        }
        if let Some(open) = state.pending_editor_open.take() {
            let cwd = std::path::PathBuf::from(&state.thread.cwd);
            match suspend_tui(&mut terminal) {
                Ok(()) => {
                    let run_result = open.command.run(&cwd);
                    resume_tui(&mut terminal)?;
                    state.notice = Some(match run_result {
                        Ok(()) => format!("opened {}", open.label),
                        Err(error) => crate::sanitize::sanitize_terminal_text(&format!(
                            "editor failed: {error}"
                        ))
                        .into_owned(),
                    });
                }
                Err(error) => {
                    let _ = resume_tui(&mut terminal);
                    state.notice = Some(
                        crate::sanitize::sanitize_terminal_text(&format!(
                            "editor launch failed: {error}"
                        ))
                        .into_owned(),
                    );
                }
            }
        }
        if crossterm::event::poll(Duration::from_millis(32))? {
            match crossterm::event::read()? {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Press {
                        if std::env::var_os("BATON_DEBUG_KEYS").is_some() {
                            eprintln!("baton key: {:?} {:?}", key.code, key.modifiers);
                        }
                        handle_key(&mut state, &store, &engine_command_sender, key);
                    }
                }
                Event::Mouse(mouse) => handle_mouse(&mut state, mouse),
                Event::Paste(text) => handle_paste(&mut state, &text),
                _ => {}
            }
        }
        spinner_frame = (spinner_frame + 1) % SPINNER_FRAMES.len();
        terminal.draw(|frame| draw(frame, &state, spinner_frame))?;
    }

    terminal::disable_raw_mode()?;
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::PopKeyboardEnhancementFlags
    );
    execute!(
        terminal.backend_mut(),
        crossterm::cursor::Show,
        terminal::LeaveAlternateScreen,
        crossterm::event::DisableMouseCapture,
        crossterm::event::DisableBracketedPaste
    )?;
    let _ = engine_command_sender.send(EngineCommand::Quit);
    Ok(())
}

fn suspend_tui<W: std::io::Write>(terminal: &mut Terminal<CrosstermBackend<W>>) -> Result<()> {
    terminal::disable_raw_mode()?;
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::PopKeyboardEnhancementFlags
    );
    execute!(
        terminal.backend_mut(),
        crossterm::cursor::Show,
        terminal::LeaveAlternateScreen,
        crossterm::event::DisableMouseCapture,
        crossterm::event::DisableBracketedPaste
    )?;
    terminal.backend_mut().flush()?;
    Ok(())
}

fn resume_tui<W: std::io::Write>(terminal: &mut Terminal<CrosstermBackend<W>>) -> Result<()> {
    terminal::enable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        terminal::EnterAlternateScreen,
        crossterm::cursor::Hide,
        crossterm::event::EnableMouseCapture,
        crossterm::event::EnableBracketedPaste
    )?;
    let _ = execute!(
        terminal.backend_mut(),
        crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        )
    );
    let size = terminal.size()?;
    terminal.resize(Rect::new(0, 0, size.width, size.height))?;
    Ok(())
}

/// Mouse selection inside the composer and the transcript. A click sets an
/// anchor, a drag extends the range, and releasing over the transcript copies
/// the selected lines. The transcript uses absolute rendered-line indices so
/// scrolling does not shift an existing selection.
fn handle_mouse(state: &mut TuiState, mouse: crossterm::event::MouseEvent) {
    use crossterm::event::{MouseButton, MouseEventKind};
    let input_index = input_index_at(state, mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(index) = input_index {
                clear_transcript_selection(state);
                state.selection_anchor = Some(index);
                state.selection = Some((index, index));
                state.input_cursor = index;
            } else if let Some(point) = transcript_point_at(state, mouse.column, mouse.row) {
                state.selection_anchor = None;
                state.selection = None;
                state.transcript_anchor.set(Some(point));
                state.transcript_selection.set(Some((point, point)));
            } else {
                state.selection_anchor = None;
                state.selection = None;
                clear_transcript_selection(state);
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if let (Some(anchor), Some(index)) = (state.selection_anchor, input_index) {
                state.selection = Some((anchor.min(index), anchor.max(index)));
                state.input_cursor = index;
            } else if let (Some(anchor), Some(point)) = (
                state.transcript_anchor.get(),
                transcript_point_for_drag(state, mouse.column, mouse.row),
            ) {
                state
                    .transcript_selection
                    .set(Some((anchor.min(point), anchor.max(point))));
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if state.transcript_anchor.get().is_some() {
                if state
                    .transcript_selection
                    .get()
                    .map(|(start, end)| start != end)
                    .unwrap_or(false)
                {
                    copy_transcript_selection(state);
                } else {
                    clear_transcript_selection(state);
                }
            }
        }
        _ => {}
    }
}

/// Bracketed paste delivers the whole selection as one event. Keep it in the
/// composer, including newlines, and never submit it. Review notes stay one
/// line because Enter saves them.
fn handle_paste(state: &mut TuiState, text: &str) {
    if text.is_empty() {
        return;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if let Some(review) = state.review.as_mut() {
        if let Some(input) = review.note_input.as_mut() {
            for character in normalized.chars() {
                input.push(if character == '\n' { ' ' } else { character });
            }
        }
        return;
    }
    if !matches!(state.overlay, Overlay::None) {
        return;
    }
    state.insert_input_str(&normalized);
    state.suggestion_index = 0;
    state.esc_primed = false;
    state.prompt_history_index = None;
}

fn clear_transcript_selection(state: &mut TuiState) {
    state.transcript_selection.set(None);
    state.transcript_anchor.set(None);
}

/// Maps a screen cell to an absolute rendered transcript line. Only the
/// visible content rows count; the scroll indicator and composer are excluded.
fn transcript_line_at(state: &TuiState, column: u16, row: u16) -> Option<usize> {
    let view = state.transcript_view.borrow();
    let view = view.as_ref()?;
    let area = view.area;
    if column < area.x
        || column >= area.x.saturating_add(area.width)
        || row < view.content_top
        || row >= area.y.saturating_add(area.height)
    {
        return None;
    }
    let offset = row.saturating_sub(view.content_top) as usize;
    if offset >= view.content_rows {
        return None;
    }
    Some((view.content_start + offset).min(view.total.saturating_sub(1)))
}

/// Drag rows clamp to the nearest visible line, so dragging past the top or
/// bottom of the transcript extends the selection instead of dropping it.
fn transcript_line_for_drag(state: &TuiState, row: u16) -> Option<usize> {
    let view = state.transcript_view.borrow();
    let view = view.as_ref()?;
    if view.content_rows == 0 || view.total == 0 {
        return None;
    }
    let offset = (row.saturating_sub(view.content_top) as usize).min(view.content_rows - 1);
    Some((view.content_start + offset).min(view.total - 1))
}

fn transcript_point_at(state: &TuiState, column: u16, row: u16) -> Option<TranscriptPoint> {
    let line = transcript_line_at(state, column, row)?;
    let view = state.transcript_view.borrow();
    let view = view.as_ref()?;
    let text = view.plain.get(line)?;
    let max = text.chars().count();
    let column = column.saturating_sub(view.area.x) as usize;
    Some(TranscriptPoint {
        line,
        column: column.min(max),
    })
}

fn transcript_point_for_drag(state: &TuiState, column: u16, row: u16) -> Option<TranscriptPoint> {
    let line = transcript_line_for_drag(state, row)?;
    let view = state.transcript_view.borrow();
    let view = view.as_ref()?;
    let text = view.plain.get(line)?;
    let max = text.chars().count();
    let column = column
        .saturating_sub(view.area.x)
        .min(view.area.width.saturating_sub(1)) as usize;
    Some(TranscriptPoint {
        line,
        column: column.min(max),
    })
}

fn transcript_selection_text(state: &TuiState) -> Option<(String, usize, usize)> {
    let (mut start, mut end) = state.transcript_selection.get()?;
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    let view = state.transcript_view.borrow();
    let view = view.as_ref()?;
    if view.plain.is_empty() || view.total == 0 {
        return None;
    }
    let last_line = view.plain.len().saturating_sub(1);
    start.line = start.line.min(last_line);
    end.line = end.line.min(last_line);
    let mut parts = Vec::new();
    for line in start.line..=end.line {
        let chars: Vec<char> = view.plain[line].chars().collect();
        let from = if line == start.line {
            start.column.min(chars.len())
        } else {
            0
        };
        let to = if line == end.line {
            end.column.min(chars.len())
        } else {
            chars.len()
        };
        parts.push(if to > from {
            chars[from..to].iter().collect::<String>()
        } else {
            String::new()
        });
    }
    let text = parts.join("\n");
    if text.is_empty() {
        return None;
    }
    let chars = text.chars().count();
    Some((text, end.line - start.line + 1, chars))
}

fn copy_transcript_selection(state: &mut TuiState) {
    let Some((text, lines, chars)) = transcript_selection_text(state) else {
        return;
    };
    match crate::clipboard::copy(&text) {
        Ok(()) => {
            state.notice = Some(format!(
                "copied {chars} character{} from {lines} transcript line{}",
                if chars == 1 { "" } else { "s" },
                if lines == 1 { "" } else { "s" }
            ))
        }
        Err(error) => state.notice = Some(format!("cannot copy transcript selection: {error}")),
    }
}

fn hide_transcript_view(state: &TuiState) {
    *state.transcript_view.borrow_mut() = None;
    state.transcript_total.set(0);
    state.transcript_selection.set(None);
    state.transcript_anchor.set(None);
}

fn tint_line_range(line: &mut Line<'_>, start: usize, end: usize, background: Color) {
    if end <= start {
        return;
    }
    let mut offset = 0usize;
    let mut spans = Vec::new();
    for span in line.spans.drain(..) {
        let chars: Vec<char> = span.content.chars().collect();
        let length = chars.len();
        let local_start = start.saturating_sub(offset).min(length);
        let local_end = end.saturating_sub(offset).min(length);
        if local_start > 0 {
            spans.push(Span::styled(
                chars[..local_start].iter().collect::<String>(),
                span.style,
            ));
        }
        if local_end > local_start {
            spans.push(Span::styled(
                chars[local_start..local_end].iter().collect::<String>(),
                span.style.bg(background),
            ));
        }
        if local_end < length {
            spans.push(Span::styled(
                chars[local_end..].iter().collect::<String>(),
                span.style,
            ));
        }
        offset = offset.saturating_add(length);
    }
    line.spans = spans;
}

fn line_plain_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn apply_engine_event(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    event: EngineEvent,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
) {
    match event {
        EngineEvent::UserEcho {
            thread_id,
            turn,
            text,
            provider,
            model,
        } => {
            if thread_id == state.thread.id {
                state.history.push(MessageRow {
                    id: -(turn as i64),
                    thread_id,
                    turn,
                    role: "user".into(),
                    provider: Some(provider.as_str().to_string()),
                    model,
                    text,
                    created_at: String::new(),
                });
                state.scroll_offset = 0;
            }
        }
        EngineEvent::TurnQueued {
            thread_id,
            provider,
        } => {
            if let Some(child) = state.multi.as_mut().and_then(|multi| {
                multi
                    .children
                    .iter_mut()
                    .find(|child| child.thread_id == thread_id)
            }) {
                child.status = MultiStatus::Queued;
                child.error = None;
            }
            if thread_id != state.thread.id {
                return;
            }
            state.running = true;
            state.queued_provider = Some(provider);
            state.streaming_text.clear();
            state.tool_lines.clear();
            state.notice = Some(format!(
                "queued for {provider}; waiting for that provider's active turn to finish"
            ));
        }
        EngineEvent::TurnStarted { thread_id } => {
            state
                .approvals
                .retain(|approval| approval.thread_id != thread_id);
            if let Some(child) = state.multi.as_mut().and_then(|multi| {
                multi
                    .children
                    .iter_mut()
                    .find(|child| child.thread_id == thread_id)
            }) {
                child.status = MultiStatus::Running;
                child.error = None;
            }
            if thread_id != state.thread.id {
                return;
            }
            state.running = true;
            state.queued_provider = None;
            state.streaming_text.clear();
            state.tool_lines.clear();
            state.notice = None;
            state.diff_output = None;
        }
        EngineEvent::TurnFinished {
            thread_id,
            ok,
            error,
            phase,
        } => {
            record_worker_followup(state, store, &thread_id, ok, error.as_deref(), phase);
            state
                .approvals
                .retain(|approval| approval.thread_id != thread_id);
            if let Some(child) = state.multi.as_mut().and_then(|multi| {
                multi
                    .children
                    .iter_mut()
                    .find(|child| child.thread_id == thread_id)
            }) {
                child.status = if ok {
                    MultiStatus::Done
                } else {
                    MultiStatus::Failed
                };
                child.error = error.clone();
                if ok {
                    let reply = store
                        .lock()
                        .unwrap()
                        .list_messages(&thread_id)
                        .ok()
                        .and_then(|messages| {
                            messages
                                .into_iter()
                                .rev()
                                .find(|message| message.role == "assistant")
                                .map(|message| message.text)
                        });
                    if let Some(reply) = reply {
                        child.reply = reply;
                    }
                }
            }
            if thread_id != state.thread.id {
                return;
            }
            state.suggestion_cache.borrow_mut().take();
            if state
                .bell
                .fire(state.bell_enabled, std::time::Instant::now())
            {
                let _ = crate::notify::emit_bell(&mut std::io::stdout());
            }
            state.running = false;
            state.queued_provider = None;
            state.streaming_text.clear();
            state.tool_lines.clear();
            {
                let guard = store.lock().unwrap();
                state.history = guard.list_messages(&state.thread.id).unwrap_or_default();
                if let Some(fresh) = guard.get_thread(&state.thread.id).unwrap_or(None) {
                    state.thread = fresh;
                }
            }
            state.scroll_offset = 0;
            if !ok {
                let detail = error.unwrap_or_else(|| "unknown error".into());
                state.notice = Some(match phase {
                    TurnPhase::Interrupted => "turn interrupted".to_string(),
                    TurnPhase::Unverified => format!("turn unverified: {detail}"),
                    _ => format!("turn failed: {detail}"),
                });
            }
            // Only advance the queue after a clean turn. A failure or an
            // interrupt should not automatically fire the next prompt.
            if ok {
                let next = store
                    .lock()
                    .unwrap()
                    .pop_queued_message(&state.thread.id)
                    .unwrap_or(None);
                if let Some(next) = next {
                    state.queued_messages = store
                        .lock()
                        .unwrap()
                        .list_queued_messages(&state.thread.id)
                        .unwrap_or_default();
                    let remaining = state.queued_messages.len();
                    let preview: String = next.chars().take(60).collect();
                    state.notice = Some(format!(
                        "sending queued message ({remaining} remaining): {preview}"
                    ));
                    submit(state, store, engine_command_sender, next);
                }
            } else if !state.queued_messages.is_empty() {
                let waiting = state.queued_messages.len();
                let prefix = state.notice.take().unwrap_or_default();
                state.notice = Some(format!(
                    "{prefix} · {waiting} queued message(s) kept; press enter to send"
                ));
            }
            if ok && state.queued_messages.is_empty() {
                let latest = state
                    .history
                    .iter()
                    .map(|message| message.turn)
                    .max()
                    .unwrap_or(0);
                let tools = state
                    .history
                    .iter()
                    .filter(|message| message.turn == latest && message.role == "tool")
                    .count();
                let has_diff = state
                    .history
                    .iter()
                    .any(|message| message.turn == latest && message.role == "diff");
                if latest > 0 && (tools > 0 || has_diff) {
                    state.notice = Some(format!(
                        "turn {latest} done · {tools} tool calls · {} · /activity to inspect",
                        if has_diff { "1 diff" } else { "no diff" }
                    ));
                }
            }
        }
        EngineEvent::ModelsLoaded {
            thread_id,
            provider,
            request_id,
            models,
            live,
            cached,
            error,
        } => {
            if thread_id != state.thread.id || request_id != state.model_request_id {
                return;
            }
            let picker_matches = matches!(
                &state.overlay,
                Overlay::ModelPicker { provider: current, .. } if *current == provider
            );
            if !picker_matches {
                return;
            }
            if models.is_empty() {
                if let Some(error) = error {
                    state.notice = Some(format!(
                        "live model catalog unavailable for {provider}: {error}"
                    ));
                }
                return;
            }
            let known = models.len().saturating_sub(live + cached);
            let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
            let default_model = resolved.for_provider(provider).model.clone();
            let mut picker_models = models;
            if !default_model.is_empty() && !picker_models.contains(&default_model) {
                picker_models.insert(0, default_model);
            }
            if let Overlay::ModelPicker {
                models: current,
                selected,
                filter,
                ..
            } = &mut state.overlay
            {
                let previous = model_filter_indices(current, filter)
                    .get(*selected)
                    .and_then(|index| current.get(*index))
                    .cloned();
                *current = picker_models;
                let filtered = model_filter_indices(current, filter);
                *selected = previous
                    .and_then(|model| filtered.iter().position(|index| current[*index] == model))
                    .unwrap_or(0);
            }
            state.notice = Some(match (&error, live, cached) {
                (Some(error), _, cached) => format!(
                    "live catalog unavailable for {provider}: {error}; showing {cached} cached and {known} known model(s)"
                ),
                (None, live, 0) => format!("loaded {live} live model(s) for {provider}"),
                (None, live, cached) => {
                    format!("loaded {live} live and {cached} cached model(s) for {provider}")
                }
            });
        }
        EngineEvent::TurnRejected {
            thread_id,
            text,
            reason,
            retry,
        } => {
            if let Some(child) = state.multi.as_mut().and_then(|multi| {
                multi
                    .children
                    .iter_mut()
                    .find(|child| child.thread_id == thread_id)
            }) {
                child.status = MultiStatus::Failed;
                child.error = Some(reason.clone());
            }
            if thread_id == state.thread.id {
                if retry {
                    state.notice = Some(format!("{reason}; retry not queued"));
                } else {
                    enqueue_message(state, store, text);
                    state.notice = Some(format!(
                        "{reason}; queued ({} waiting)",
                        state.queued_messages.len()
                    ));
                }
            }
        }
        EngineEvent::SteerRejected {
            thread_id,
            text,
            reason,
        } => {
            if thread_id == state.thread.id {
                if state.running {
                    enqueue_message(state, store, text);
                    state.notice = Some(format!(
                        "steer not delivered ({reason}); queued for after this turn ({} waiting)",
                        state.queued_messages.len()
                    ));
                } else {
                    // The turn ended before the harness took the steer. Run it
                    // now instead of leaving it in a queue no turn will drain.
                    submit(state, store, engine_command_sender, text);
                    let notice = if reason.contains("turn ended") {
                        "the turn ended; sending as a new message".to_string()
                    } else {
                        format!("steer not delivered ({reason}); sending as a new message")
                    };
                    state.notice = Some(notice);
                }
            }
        }
        EngineEvent::Turn(_) => {}
    }
}

fn apply_orchestration_event(state: &mut TuiState, event: OrchestrationEvent) {
    match event {
        OrchestrationEvent::Preview(preview) => {
            state.orchestration_pending = false;
            state.orchestration_cancelling = false;
            state.orchestration_workers.clear();
            state.orchestration_report = None;
            state.orchestration_scroll = 0;
            state.orchestration_selected = 0;
            state.notice = Some(format!(
                "plan ready · {} worker(s) · enter to run · esc to edit",
                preview.plan.tasks.len()
            ));
            state.overlay = Overlay::OrchestrationPreview { preview };
        }
        OrchestrationEvent::PreviewFailed(error) => {
            state.orchestration_pending = false;
            state.orchestration_cancelling = false;
            if error == orchestrate::CANCELLED_ERROR {
                state.notice = Some("planning cancelled".into());
            } else {
                state.notice = Some(format!("planning failed: {error}"));
            }
        }
        OrchestrationEvent::Done(report) => {
            state.orchestration_pending = false;
            state.orchestration_cancelling = false;
            state.orchestration_workers.clear();
            state.orchestration_scroll = 0;
            state.orchestration_confirm_ship = false;
            state.orchestration_ship_report = None;
            let mut summary = format!(
                "run {} · {}\n{}",
                &report.run_id[..8.min(report.run_id.len())],
                report.status,
                report.goal
            );
            for (index, task) in report.tasks.iter().enumerate() {
                summary.push_str(&format!(
                    "\n  [{}] {} · {} · {}",
                    index + 1,
                    task.title,
                    task.provider,
                    task.status
                ));
                if let Some(commit) = &task.commit {
                    summary.push_str(&format!(" · {}", &commit[..8.min(commit.len())]));
                }
            }
            record_orchestration_message(state, summary);
            state.notice = Some(if report.status == "cancelled" {
                format!("orchestration cancelled: {} worker(s)", report.tasks.len())
            } else {
                format!(
                    "orchestration {}: {} worker(s)",
                    report.status,
                    report.tasks.len()
                )
            });
            state.orchestration_report = Some(*report);
        }
        OrchestrationEvent::Failed(error) => {
            state.orchestration_pending = false;
            state.orchestration_cancelling = false;
            state.orchestration_workers.clear();
            state.orchestration_report = None;
            state.orchestration_scroll = 0;
            state.orchestration_selected = 0;
            state.orchestration_confirm_ship = false;
            state.orchestration_ship_report = None;
            if error == orchestrate::CANCELLED_ERROR {
                record_orchestration_message(state, "run cancelled".to_string());
                state.notice = Some("orchestration cancelled".into());
            } else {
                record_orchestration_message(state, format!("run failed · {error}"));
                state.notice = Some(format!("orchestration failed: {error}"));
            }
        }
        OrchestrationEvent::Progress(progress) => match progress {
            OrchestrationProgress::PlanReady { tasks, .. } => {
                state.orchestration_workers = tasks
                    .iter()
                    .enumerate()
                    .map(|(index, task)| OrchestrationWorkerView {
                        index: index + 1,
                        title: task.title.clone(),
                        provider: ProviderId::parse(&task.provider).unwrap_or(ProviderId::Codex),
                        model: String::new(),
                        status: "queued".to_string(),
                        worktree: None,
                        error: None,
                    })
                    .collect();
                state.notice = Some(format!(
                    "orchestrating: {} worker(s) planned",
                    state.orchestration_workers.len()
                ));
            }
            OrchestrationProgress::WorkerStarted {
                index,
                title,
                provider,
                model,
                worktree,
            } => {
                let view = orchestration_worker(state, index, &title);
                view.provider = provider;
                view.model = model;
                view.status = "running".to_string();
                view.worktree = worktree.map(|path| path.display().to_string());
            }
            OrchestrationProgress::WorkerFinished {
                index,
                title,
                status,
                commit,
                error,
            } => {
                let view = orchestration_worker(state, index, &title);
                view.status = if status == "completed" {
                    commit
                        .as_ref()
                        .map(|commit| format!("completed · {}", &commit[..8.min(commit.len())]))
                        .unwrap_or_else(|| "completed".to_string())
                } else {
                    status
                };
                view.error = error;
            }
        },
        OrchestrationEvent::Integrated(report) => {
            state.orchestration_integrating = false;
            state.orchestration_confirm_integrate = false;
            let notice = match &report.conflict {
                Some(conflict) => format!(
                    "integration conflict in task {}: {} · {} merged",
                    conflict.index,
                    conflict.files.join(", "),
                    report.merged.len()
                ),
                None => format!(
                    "integration done: {} merged, {} skipped",
                    report.merged.len(),
                    report.skipped.len()
                ),
            };
            record_orchestration_message(state, format!("integration · {notice}"));
            state.notice = Some(notice);
            state.orchestration_integrate_report = Some(*report);
        }
        OrchestrationEvent::IntegrateFailed(error) => {
            state.orchestration_integrating = false;
            record_orchestration_message(state, format!("integration failed · {error}"));
            state.notice = Some(format!("integration failed: {error}"));
        }
        OrchestrationEvent::Shipped(report) => {
            state.orchestration_shipping = false;
            state.orchestration_confirm_ship = false;
            if let Some(run) = state.orchestration_report.as_mut() {
                for shipped in &report.opened {
                    if let Some(task) = run.tasks.get_mut(shipped.index.saturating_sub(1)) {
                        task.pr_url = Some(shipped.pr_url.clone());
                    }
                }
            }
            let notice = format!(
                "ship done: {} PR(s), {} skipped, {} failed",
                report.opened.len(),
                report.skipped.len(),
                report.failed.len()
            );
            let mut message = format!("ship · {notice}");
            for task in &report.opened {
                message.push_str(&format!("\n  [{}] {}", task.index, task.pr_url));
            }
            for task in &report.failed {
                message.push_str(&format!(
                    "\n  failed [{}] {} · {}",
                    task.index, task.title, task.reason
                ));
            }
            record_orchestration_message(state, message);
            state.notice = Some(notice);
            state.orchestration_ship_report = Some(*report);
        }
        OrchestrationEvent::ShipFailed(error) => {
            state.orchestration_shipping = false;
            record_orchestration_message(state, format!("ship failed · {error}"));
            state.notice = Some(format!("ship failed: {error}"));
        }
        OrchestrationEvent::Reviewed(report) => {
            state.orchestration_reviewing = false;
            state.orchestration_confirm_review = false;
            let approved = report
                .tasks
                .iter()
                .filter(|task| task.review_status.as_deref() == Some(orchestrate::REVIEW_APPROVE))
                .count();
            let blocked = report
                .tasks
                .iter()
                .filter(|task| {
                    matches!(
                        task.review_status.as_deref(),
                        Some(orchestrate::REVIEW_PENDING)
                            | Some(orchestrate::REVIEW_REQUEST_CHANGES)
                            | Some(orchestrate::REVIEW_FAILED)
                    )
                })
                .count();
            let notice = format!("review done: {approved} approved, {blocked} blocked");
            record_orchestration_message(state, format!("review · {notice}"));
            state.notice = Some(notice);
            let same_run = state
                .orchestration_report
                .as_ref()
                .map(|open| open.run_id == report.run_id)
                .unwrap_or(false);
            if same_run {
                state.orchestration_report = Some(*report);
            }
        }
        OrchestrationEvent::ReviewFailed(error) => {
            state.orchestration_reviewing = false;
            record_orchestration_message(state, format!("review failed · {error}"));
            state.notice = Some(format!("review failed: {error}"));
        }
    }
}

fn orchestration_worker<'a>(
    state: &'a mut TuiState,
    index: usize,
    title: &str,
) -> &'a mut OrchestrationWorkerView {
    if let Some(position) = state
        .orchestration_workers
        .iter()
        .position(|worker| worker.index == index)
    {
        return &mut state.orchestration_workers[position];
    }
    state.orchestration_workers.push(OrchestrationWorkerView {
        index,
        title: title.to_string(),
        provider: ProviderId::Codex,
        model: String::new(),
        status: "queued".to_string(),
        worktree: None,
        error: None,
    });
    let position = state.orchestration_workers.len() - 1;
    &mut state.orchestration_workers[position]
}

fn start_integration(state: &mut TuiState) {
    let Some(report) = state.orchestration_report.as_ref() else {
        return;
    };
    if state.orchestration_integrating {
        return;
    }
    let run_id = report.run_id.clone();
    let cwd = report
        .repo_root
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(&state.thread.cwd));
    let home = state.home.clone();
    state.orchestration_integrating = true;
    state.orchestration_confirm_integrate = false;
    state.orchestration_integrate_report = None;
    state.notice = Some("integrating worker branches...".into());
    let sender = state.orchestration_sender.clone();
    std::thread::spawn(move || {
        let result = BatonStore::open(&home.join("baton.sqlite"))
            .and_then(|store| orchestrate::integrate(&store, &cwd, &run_id, &[]));
        let event = match result {
            Ok(report) => OrchestrationEvent::Integrated(Box::new(report)),
            Err(error) => OrchestrationEvent::IntegrateFailed(error.to_string()),
        };
        let _ = sender.send(event);
    });
}

fn start_shipping(state: &mut TuiState) {
    let Some(report) = state.orchestration_report.as_ref() else {
        return;
    };
    if state.orchestration_shipping {
        return;
    }
    let run_id = report.run_id.clone();
    let cwd = report
        .repo_root
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(&state.thread.cwd));
    let home = state.home.clone();
    state.orchestration_shipping = true;
    state.orchestration_confirm_ship = false;
    state.orchestration_ship_report = None;
    state.notice = Some("pushing worker branches and opening PRs...".into());
    let sender = state.orchestration_sender.clone();
    std::thread::spawn(move || {
        let result = BatonStore::open(&home.join("baton.sqlite"))
            .and_then(|store| orchestrate::open_prs(&store, &cwd, &run_id, &[]));
        let event = match result {
            Ok(report) => OrchestrationEvent::Shipped(Box::new(report)),
            Err(error) => OrchestrationEvent::ShipFailed(error.to_string()),
        };
        let _ = sender.send(event);
    });
}

fn start_review(state: &mut TuiState) {
    let Some(report) = state.orchestration_report.as_ref() else {
        return;
    };
    let run_id = report.run_id.clone();
    let cwd = report
        .repo_root
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(&state.thread.cwd));
    start_review_run(state, run_id, cwd, Vec::new());
}

fn start_review_run(
    state: &mut TuiState,
    run_id: String,
    cwd: std::path::PathBuf,
    selection: Vec<usize>,
) {
    if state.orchestration_reviewing {
        return;
    }
    let home = state.home.clone();
    let permission_override = Some(state.permission_mode);
    state.orchestration_reviewing = true;
    state.orchestration_confirm_review = false;
    state.notice = Some(if selection.is_empty() {
        "reviewing completed worker commits...".into()
    } else {
        "auto-reviewing the follow-up commit...".into()
    });
    let sender = state.orchestration_sender.clone();
    std::thread::spawn(move || {
        let result = BatonStore::open(&home.join("baton.sqlite")).and_then(|store| {
            orchestrate::review_run(
                &store,
                &home,
                &cwd,
                &run_id,
                &selection,
                permission_override,
            )
        });
        let event = match result {
            Ok(report) => OrchestrationEvent::Reviewed(Box::new(report)),
            Err(error) => OrchestrationEvent::ReviewFailed(error.to_string()),
        };
        let _ = sender.send(event);
    });
}

const ORCHESTRATE_USAGE: &str =
    "usage: /orchestrate [--plan-only] [--max-tasks N] [--plan-file path] <goal>";

#[derive(Debug, PartialEq, Eq)]
struct OrchestrateArgs {
    goal: String,
    max_tasks: usize,
    plan_file: Option<String>,
    plan_only: bool,
}

fn parse_orchestrate_args(args: &[String]) -> std::result::Result<OrchestrateArgs, String> {
    let mut goal_parts: Vec<String> = Vec::new();
    let mut max_tasks = 4usize;
    let mut plan_file = None;
    let mut plan_only = false;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--max-tasks" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(format!("--max-tasks needs a number · {ORCHESTRATE_USAGE}"));
                };
                let Ok(value) = value.parse::<usize>() else {
                    return Err(format!("--max-tasks must be a number, got \"{value}\""));
                };
                max_tasks = value.clamp(1, orchestrate::MAX_TASKS);
                index += 2;
            }
            "--plan-file" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(format!("--plan-file needs a path · {ORCHESTRATE_USAGE}"));
                };
                plan_file = Some(value.clone());
                index += 2;
            }
            "--plan-only" | "--preview" => {
                plan_only = true;
                index += 1;
            }
            "--help" | "-h" => return Err(ORCHESTRATE_USAGE.to_string()),
            "--provider" | "--model" | "--effort" => {
                return Err(
                    "orchestrate uses role settings; edit roles.json instead of --provider, --model, or --effort"
                        .to_string(),
                );
            }
            other
                if other.starts_with("--provider=")
                    || other.starts_with("--model=")
                    || other.starts_with("--effort=") =>
            {
                return Err(
                    "orchestrate uses role settings; edit roles.json instead of --provider, --model, or --effort"
                        .to_string(),
                );
            }
            other => {
                goal_parts.push(other.to_string());
                index += 1;
            }
        }
    }
    let goal = goal_parts.join(" ");
    if goal.trim().is_empty() && plan_file.is_none() {
        return Err(ORCHESTRATE_USAGE.to_string());
    }
    Ok(OrchestrateArgs {
        goal,
        max_tasks,
        plan_file,
        plan_only,
    })
}

fn recent_thread_notice(
    store: &BatonStore,
    cwd: &str,
    current_thread_id: &str,
    is_new: bool,
    has_prompt: bool,
) -> Option<String> {
    if !is_new || has_prompt {
        return None;
    }
    let count = store
        .list_threads_for_path(std::path::Path::new(cwd))
        .ok()?
        .iter()
        .filter(|thread| thread.id != current_thread_id)
        .count();
    (count > 0).then(|| format!("{count} recent thread(s) in this folder · /threads to open one"))
}

fn record_orchestration_message(state: &mut TuiState, text: String) {
    let result = state.store.lock().unwrap().add_message(
        &state.thread.id,
        0,
        "orchestration",
        None,
        None,
        &text,
    );
    if let Ok(id) = result {
        state.history.push(MessageRow {
            id,
            thread_id: state.thread.id.clone(),
            turn: 0,
            role: "orchestration".to_string(),
            provider: None,
            model: None,
            text,
            created_at: String::new(),
        });
    }
}

fn orchestration_task_position(store: &BatonStore, run_id: &str, task_id: &str) -> Option<usize> {
    store
        .list_orchestration_tasks(run_id)
        .ok()?
        .iter()
        .position(|task| task.id == task_id)
        .map(|index| index + 1)
}

fn maybe_auto_review(state: &mut TuiState, outcome: &orchestrate::WorkerFollowupOutcome) {
    if !state.auto_review
        || outcome.status != "completed"
        || outcome.commit.is_none()
        || outcome.error.is_some()
        || outcome.question.is_some()
    {
        return;
    }
    match crate::roles::load(&state.home) {
        Ok(registry) if registry.review => {}
        _ => return,
    }
    let position = {
        let guard = state.store.lock().unwrap();
        orchestration_task_position(&guard, &outcome.run_id, &outcome.task_id)
    };
    let Some(position) = position else {
        return;
    };
    start_review_run(
        state,
        outcome.run_id.clone(),
        std::path::PathBuf::from(&state.thread.cwd),
        vec![position],
    );
}

fn record_worker_followup(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    thread_id: &str,
    ok: bool,
    error: Option<&str>,
    phase: TurnPhase,
) {
    let outcome = {
        let guard = store.lock().unwrap();
        orchestrate::record_worker_followup(&guard, thread_id, ok, error, phase)
    };
    if thread_id != state.thread.id {
        return;
    }
    match outcome {
        Ok(Some(outcome)) => {
            let run = &outcome.run_id[..8.min(outcome.run_id.len())];
            if let Some(error) = &outcome.error {
                // A failure after a prior commit does not roll the task back.
                if outcome.commit.is_none() {
                    let label = if outcome.status == "cancelled" {
                        "cancellation"
                    } else {
                        "failure"
                    };
                    state.notice = Some(format!("worker {label} recorded in run {run} · {error}"));
                }
            } else if outcome.question.is_some() {
                state.notice = Some(match &outcome.commit {
                    Some(commit) => format!(
                        "worker question recorded in run {run} · commit {}",
                        &commit[..8.min(commit.len())]
                    ),
                    None => format!("worker question recorded in run {run} · no file changes"),
                });
            } else {
                state.notice = Some(match &outcome.commit {
                    Some(commit) => format!(
                        "worker follow-up recorded in run {run} · commit {}",
                        &commit[..8.min(commit.len())]
                    ),
                    None => format!("worker follow-up recorded in run {run} · no file changes"),
                });
            }
            maybe_auto_review(state, &outcome);
        }
        Ok(None) => {}
        Err(error) => state.notice = Some(error.to_string()),
    }
}

fn resolve_plan_path(cwd: &str, plan_file: Option<String>) -> Option<std::path::PathBuf> {
    plan_file.map(|path| {
        let path = std::path::PathBuf::from(path);
        if path.is_absolute() {
            path
        } else {
            std::path::Path::new(cwd).join(path)
        }
    })
}

fn effective_orchestration_goal(goal: &str, plan_path: Option<&std::path::Path>) -> String {
    if goal.trim().is_empty() {
        plan_path
            .map(|path| format!("plan file {}", path.display()))
            .unwrap_or_else(|| "orchestration".to_string())
    } else {
        goal.to_string()
    }
}

fn load_orchestration_coordinator(
    home: &std::path::Path,
    goal: &str,
    plan_path: Option<&std::path::Path>,
) -> anyhow::Result<crate::roles::RoleSpec> {
    let registry = crate::roles::load(home)?;
    Ok(registry
        .get(orchestrate::coordinator_role_for(goal, plan_path))
        .clone())
}

fn request_orchestration_preview(
    state: &mut TuiState,
    goal: String,
    max_tasks: usize,
    plan_file: Option<String>,
) {
    if state.orchestration_pending {
        state.notice = Some("an orchestration is already running".into());
        return;
    }
    if goal.trim().is_empty() && plan_file.is_none() {
        state.notice = Some(ORCHESTRATE_USAGE.into());
        return;
    }
    start_orchestration_preview(state, goal, max_tasks, plan_file);
}

fn start_orchestration_preview(
    state: &mut TuiState,
    goal: String,
    max_tasks: usize,
    plan_file: Option<String>,
) {
    let cwd = state.thread.cwd.clone();
    let home = state.home.clone();
    let plan_path = resolve_plan_path(&cwd, plan_file);
    let effective_goal = effective_orchestration_goal(&goal, plan_path.as_deref());
    let planner = match load_orchestration_coordinator(&home, &effective_goal, plan_path.as_deref())
    {
        Ok(role) => role,
        Err(error) => {
            state.notice = Some(format!("cannot load roles: {error}"));
            return;
        }
    };
    let provider = planner.provider;
    let model = planner.model.clone();
    let permission_mode = state.permission_mode;
    let dirty_source = crate::worktree::repo_root(std::path::Path::new(&cwd))
        .ok()
        .and_then(|root| crate::worktree::is_dirty(&root).ok())
        .unwrap_or(false);
    state.orchestration_pending = true;
    state.orchestration_cancelling = false;
    let cancel = Arc::new(AtomicBool::new(false));
    state.orchestration_cancel = cancel.clone();
    state.notice = Some("planning preview...".into());
    let sender = state.orchestration_sender.clone();
    std::thread::spawn(move || {
        let result = orchestrate::plan(
            &effective_goal,
            std::path::Path::new(&cwd),
            &home,
            provider,
            &model,
            max_tasks,
            plan_path.as_deref(),
            permission_mode,
            Some(cancel.as_ref()),
        );
        let event = match result {
            Ok(plan) => OrchestrationEvent::Preview(Box::new(OrchestrationPreview {
                goal: effective_goal,
                plan,
                coordinator: provider,
                coordinator_model: model,
                dirty_source,
            })),
            Err(error) => OrchestrationEvent::PreviewFailed(error.to_string()),
        };
        let _ = sender.send(event);
    });
}

fn write_preview_plan(
    home: &std::path::Path,
    plan: &orchestrate::Plan,
) -> Result<std::path::PathBuf> {
    let dir = home.join("plans");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("preview-{}.json", uuid::Uuid::new_v4()));
    std::fs::write(&path, serde_json::to_string_pretty(plan)?)?;
    Ok(path)
}

fn start_previewed_orchestration(state: &mut TuiState, preview: OrchestrationPreview) {
    let path = match write_preview_plan(&state.home, &preview.plan) {
        Ok(path) => path,
        Err(error) => {
            state.notice = Some(format!("cannot write preview plan: {error}"));
            return;
        }
    };
    state.overlay = Overlay::None;
    let coordinator = preview.coordinator;
    let coordinator_model = preview.coordinator_model.clone();
    start_orchestration(
        state,
        preview.goal,
        preview.plan.tasks.len().max(1),
        Some(path.to_string_lossy().to_string()),
        Some((coordinator, coordinator_model)),
    );
}

fn request_orchestration(
    state: &mut TuiState,
    goal: String,
    max_tasks: usize,
    plan_file: Option<String>,
) {
    if state.orchestration_pending {
        state.notice = Some("an orchestration is already running".into());
        return;
    }
    if goal.trim().is_empty() && plan_file.is_none() {
        state.notice = Some(ORCHESTRATE_USAGE.into());
        return;
    }
    let dirty = crate::worktree::repo_root(std::path::Path::new(&state.thread.cwd))
        .ok()
        .and_then(|root| crate::worktree::is_dirty(&root).ok())
        .unwrap_or(false);
    if dirty {
        state.overlay = Overlay::DirtyConfirm {
            goal,
            max_tasks,
            plan_file,
        };
        state.notice = None;
        return;
    }
    start_orchestration(state, goal, max_tasks, plan_file, None);
}

fn start_orchestration(
    state: &mut TuiState,
    goal: String,
    max_tasks: usize,
    plan_file: Option<String>,
    coordinator: Option<(ProviderId, String)>,
) {
    if state.orchestration_pending {
        state.notice = Some("an orchestration is already running".into());
        return;
    }
    if goal.trim().is_empty() && plan_file.is_none() {
        state.notice = Some(ORCHESTRATE_USAGE.into());
        return;
    }
    let cwd = state.thread.cwd.clone();
    let home = state.home.clone();
    let permission_mode = state.permission_mode;
    let plan_path = resolve_plan_path(&cwd, plan_file);
    let effective_goal = effective_orchestration_goal(&goal, plan_path.as_deref());
    let (provider, model) = match coordinator {
        Some(coordinator) => coordinator,
        None => {
            let planner =
                match load_orchestration_coordinator(&home, &effective_goal, plan_path.as_deref()) {
                    Ok(role) => role,
                    Err(error) => {
                        state.notice = Some(format!("cannot load roles: {error}"));
                        return;
                    }
                };
            (planner.provider, planner.model)
        }
    };
    let result = {
        let guard = state.store.lock().unwrap();
        ensure_persisted(&guard, &mut state.thread)
    };
    if let Err(error) = result {
        state.notice = Some(format!("cannot start orchestration: {error}"));
        return;
    }
    if state.thread.title == "New thread" {
        let title = crate::handoff::derive_title(&effective_goal);
        state.thread.title = title.clone();
        let _ = state
            .store
            .lock()
            .unwrap()
            .set_thread_title(&state.thread.id, &title);
    }
    state.prompt_history.push(effective_goal.clone());
    state.prompt_history_index = None;
    {
        let guard = state.store.lock().unwrap();
        let _ = guard.record_prompt(&state.thread.cwd, &effective_goal);
    }
    let goal_message = format!("goal · {effective_goal}");
    record_orchestration_message(state, goal_message);
    state.orchestration_pending = true;
    state.orchestration_cancelling = false;
    let cancel = Arc::new(AtomicBool::new(false));
    state.orchestration_cancel = cancel.clone();
    state.orchestration_workers.clear();
    state.orchestration_report = None;
    state.orchestration_scroll = 0;
    state.notice = Some(if plan_path.is_some() {
        "orchestrating: starting worker plan...".into()
    } else {
        "orchestrating: coordinator planning...".into()
    });
    let sender = state.orchestration_sender.clone();
    std::thread::spawn(move || {
        let cancel_for_run = cancel.clone();
        let progress_sender = std::sync::Mutex::new(sender.clone());
        let progress = move |event: OrchestrationProgress| {
            if let Ok(sender) = progress_sender.lock() {
                let _ = sender.send(OrchestrationEvent::Progress(event));
            }
        };
        let result = BatonStore::open(&home.join("baton.sqlite")).and_then(|store| {
            orchestrate::run_with_progress(
                &effective_goal,
                std::path::Path::new(&cwd),
                &home,
                provider,
                &model,
                max_tasks,
                plan_path.as_deref(),
                &store,
                permission_mode,
                Some(&progress as &orchestrate::ProgressFn<'_>),
                Some(cancel_for_run.as_ref()),
            )
        });
        let event = match result {
            Ok(report) => OrchestrationEvent::Done(Box::new(report)),
            Err(error) => OrchestrationEvent::Failed(error.to_string()),
        };
        let _ = sender.send(event);
    });
}

fn apply_turn_event(state: &mut TuiState, event: TurnEvent) {
    match event {
        TurnEvent::TextDelta { text } => {
            state
                .streaming_text
                .push_str(&crate::sanitize::sanitize_terminal_text(&text));
        }
        TurnEvent::AssistantText { .. } => {}
        TurnEvent::ToolStarted { id, tool, detail } => {
            let label = match detail {
                Some(detail) => format!("{tool} {detail}"),
                None => tool,
            };
            if let Some(id) = id.as_deref() {
                if let Some(line) = state.tool_lines.iter_mut().rev().find(|line| {
                    line.status == ToolStatus::Running && line.id.as_deref() == Some(id)
                }) {
                    line.label = label;
                    return;
                }
            }
            state.tool_lines.push(ToolLine {
                id,
                label,
                status: ToolStatus::Running,
            });
        }
        TurnEvent::ToolCompleted {
            id,
            tool,
            detail,
            exit_code,
        } => {
            let label = match detail {
                Some(detail) => format!("{tool} {detail}"),
                None => tool,
            };
            let status = if exit_code.unwrap_or(0) != 0 {
                ToolStatus::Failed
            } else {
                ToolStatus::Done
            };
            let matched = match id.as_deref() {
                Some(id) => state.tool_lines.iter_mut().rev().find(|line| {
                    line.status == ToolStatus::Running && line.id.as_deref() == Some(id)
                }),
                None => state
                    .tool_lines
                    .iter_mut()
                    .rev()
                    .find(|line| line.status == ToolStatus::Running),
            };
            if let Some(line) = matched {
                line.status = status;
            } else {
                state.tool_lines.push(ToolLine { id, label, status });
            }
        }
        TurnEvent::SubagentStarted { id, name, detail } => {
            let label = match detail {
                Some(detail) if !detail.is_empty() => format!("{name} · {detail}"),
                _ => name,
            };
            if let Some(id) = id.as_deref() {
                if let Some(entry) = state
                    .live_subagents
                    .iter_mut()
                    .rev()
                    .find(|entry| entry.status == "running" && entry.id.as_deref() == Some(id))
                {
                    entry.label = label;
                    return;
                }
            }
            state.live_subagents.push(AgentEntry {
                id,
                label,
                status: "running".to_string(),
                turn: 0,
                live: true,
            });
        }
        TurnEvent::SubagentFinished {
            id,
            name,
            status,
            detail,
        } => {
            let label = match detail {
                Some(detail) if !detail.is_empty() => format!("{name} · {detail}"),
                _ => name.clone(),
            };
            let matched = match id.as_deref() {
                Some(id) => state
                    .live_subagents
                    .iter_mut()
                    .rev()
                    .find(|entry| entry.status == "running" && entry.id.as_deref() == Some(id)),
                None => state
                    .live_subagents
                    .iter_mut()
                    .rev()
                    .find(|entry| entry.status == "running" && entry.label.starts_with(&name)),
            };
            match matched {
                Some(entry) => {
                    entry.status = status;
                    entry.label = label;
                }
                None => state.live_subagents.push(AgentEntry {
                    id,
                    label,
                    status,
                    turn: 0,
                    live: true,
                }),
            }
        }
        TurnEvent::ProviderTurnId { .. }
        | TurnEvent::ProviderSession { .. }
        | TurnEvent::Usage { .. } => {}
        // Approval requests need their thread id, so the run loop routes them
        // through apply_turn_event_for_thread before calling this function.
        TurnEvent::ApprovalRequest { .. } => {}
        TurnEvent::TurnCompleted { .. }
        | TurnEvent::TurnInterrupted { .. }
        | TurnEvent::TurnFailed { .. } => {
            state.live_subagents.clear();
        }
    }
}

fn apply_turn_event_for_thread(state: &mut TuiState, thread_id: String, event: TurnEvent) {
    if let Some(child) = state.multi.as_mut().and_then(|multi| {
        multi
            .children
            .iter_mut()
            .find(|child| child.thread_id == thread_id)
    }) {
        match &event {
            TurnEvent::TextDelta { text } => child.reply.push_str(text),
            TurnEvent::TurnFailed { error } => {
                child.status = MultiStatus::Failed;
                child.error = Some(error.clone());
            }
            TurnEvent::TurnInterrupted { reason } => {
                child.status = MultiStatus::Failed;
                child.error = Some(reason.clone().unwrap_or_else(|| "interrupted".into()));
            }
            _ => {}
        }
    }
    match event {
        TurnEvent::ApprovalRequest {
            summary, respond, ..
        } => state.approvals.push(ApprovalState {
            thread_id,
            summary,
            respond,
        }),
        event if thread_id == state.thread.id => apply_turn_event(state, event),
        _ => {}
    }
}

fn load_thread_state(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, thread: ThreadRow) {
    state.permission_mode = thread.permission_mode;
    state.goal = thread.goal.clone();
    state.goal_paused = thread.goal_paused;
    state.thread = thread.clone();
    let guard = store.lock().unwrap();
    state.history = guard.list_messages(&thread.id).unwrap_or_default();
    state.queued_messages = guard.list_queued_messages(&thread.id).unwrap_or_default();
    state.branch_label = git_branch_label(std::path::Path::new(&thread.cwd));
    state.diff_output = None;
    state.scroll_offset = 0;
    state.notice = Some(format!("opened {}", thread.title));
}

fn input_index_at(state: &TuiState, column: u16, row: u16) -> Option<usize> {
    let layout = state.input_layout.borrow();
    let line = layout.iter().find(|line| line.screen_y == row)?;
    let column = column.saturating_sub(line.screen_x_start) as usize;
    Some((line.char_start + line.scroll + column).min(line.char_start + line.line_len))
}

fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

fn model_filter_indices(models: &[String], filter: &str) -> Vec<usize> {
    let needle = filter.as_bytes();
    if needle.is_empty() {
        return (0..models.len()).collect();
    }
    models
        .iter()
        .enumerate()
        .filter(|(_, model)| {
            model
                .as_bytes()
                .windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle))
        })
        .map(|(index, _)| index)
        .collect()
}

fn split_line_target(query: &str) -> (String, Option<u64>) {
    crate::files::split_line_target(query)
}

fn grep_filter_indices(matches: &[crate::grep::ContentMatch], query: &str) -> Vec<usize> {
    let tokens = query
        .trim()
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect::<Vec<_>>();
    if tokens.is_empty() {
        return (0..matches.len()).collect();
    }
    matches
        .iter()
        .enumerate()
        .filter(|(_, matched)| {
            let haystack =
                format!("{}:{} {}", matched.path, matched.line, matched.text).to_lowercase();
            tokens.iter().all(|token| haystack.contains(token))
        })
        .map(|(index, _)| index)
        .collect()
}

fn files_filter_indices(entries: &[String], query: &str, recent: &[String]) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..entries.len()).collect();
    }
    crate::files::ranked_indices_with_recent(entries, query, recent)
}

fn suggestions_for(state: &TuiState) -> Vec<CommandSuggestion> {
    let key = (
        state.input.clone(),
        state.thread.id.clone(),
        state.thread.current_provider,
        state.thread.current_model.clone(),
        state.history.len(),
        state.file_ref.entries.len(),
        state.file_ref.loading,
    );
    if let Some((cached_key, suggestions)) = state.suggestion_cache.borrow().as_ref() {
        if cached_key == &key {
            return suggestions.clone();
        }
    }
    let suggestions = compute_suggestions(state);
    *state.suggestion_cache.borrow_mut() = Some((key, suggestions.clone()));
    suggestions
}

/// The `@` token ending at the caret, when it is a file mention. A mention
/// must start the token, so an address such as `a@b` never opens the picker.
fn file_reference_token(input: &str, cursor: usize) -> Option<(usize, usize, String)> {
    let chars = input.chars().collect::<Vec<_>>();
    let cursor = cursor.min(chars.len());
    let mut start = cursor;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    if chars.get(start) != Some(&'@') || cursor - start < 2 {
        return None;
    }
    Some((start, cursor, chars[start + 1..cursor].iter().collect()))
}

fn file_reference_suggestions(state: &TuiState) -> Vec<CommandSuggestion> {
    if state.input.starts_with('/') {
        return Vec::new();
    }
    let Some((start, end, query)) = file_reference_token(&state.input, state.input_cursor) else {
        return Vec::new();
    };
    if state.file_ref.entries.is_empty() {
        return Vec::new();
    }
    crate::files::ranked_indices(&state.file_ref.entries, &query)
        .into_iter()
        .take(FILE_REF_SUGGESTIONS)
        .filter_map(|index| state.file_ref.entries.get(index))
        .map(|path| CommandSuggestion {
            insert: path.clone(),
            description: "project file".to_string(),
            replace: Some((start, end)),
        })
        .collect()
}

fn ensure_file_reference_index(state: &mut TuiState) {
    if state.input.starts_with('/') {
        return;
    }
    if file_reference_token(&state.input, state.input_cursor).is_none() {
        return;
    }
    let root = state.thread.cwd.clone();
    if state.file_ref.root.as_deref() == Some(root.as_str()) {
        return;
    }
    state.file_ref.request += 1;
    let request = state.file_ref.request;
    state.file_ref.root = Some(root.clone());
    state.file_ref.loading = true;
    state.file_ref.error = None;
    state.file_ref.entries.clear();
    state.suggestion_cache.borrow_mut().take();
    let sender = state.file_ref_sender.clone();
    std::thread::spawn(move || {
        let index_root = root.clone();
        let result = crate::files::list_files(
            std::path::Path::new(&index_root),
            crate::files::FileOptions {
                query: None,
                limit: FILE_REF_LIMIT,
                include_ignored: false,
                recent: &[],
            },
        )
        .map(|listing| listing.files)
        .map_err(|error| error.to_string());
        let _ = sender.send(FileRefEvent::Loaded {
            root,
            request,
            result,
        });
    });
}

fn apply_file_ref_event(state: &mut TuiState, event: FileRefEvent) {
    let FileRefEvent::Loaded {
        root,
        request,
        result,
    } = event;
    if request != state.file_ref.request || state.file_ref.root.as_deref() != Some(root.as_str()) {
        return;
    }
    state.file_ref.loading = false;
    match result {
        Ok(entries) => {
            state.file_ref.entries = entries;
            state.file_ref.error = None;
        }
        Err(error) => {
            state.file_ref.entries.clear();
            state.file_ref.error = Some(error);
        }
    }
    state.suggestion_cache.borrow_mut().take();
}

fn apply_suggestion(state: &mut TuiState, suggestion: &CommandSuggestion) {
    match suggestion.replace {
        Some((start, end)) => {
            state.replace_input_range(start, end, &format!("@{} ", suggestion.insert))
        }
        None => state.set_input(format!("{} ", suggestion.insert)),
    }
    state.suggestion_index = 0;
}

fn compute_suggestions(state: &TuiState) -> Vec<CommandSuggestion> {
    let input = state.input.as_str();
    if !input.starts_with('/') {
        return file_reference_suggestions(state);
    }
    if let Some(space) = input.find(' ') {
        let token = &input[..space];
        let command = if let Some((command, _)) =
            SLASH_COMMANDS.iter().find(|(command, _)| *command == token)
        {
            *command
        } else {
            let mut matches = SLASH_COMMANDS
                .iter()
                .filter(|(command, _)| command.starts_with(token));
            let Some((command, _)) = matches.next() else {
                return Vec::new();
            };
            if matches.next().is_some() {
                return Vec::new();
            }
            *command
        };
        let prefix = format!("{command} {}", &input[space + 1..]);
        let prefix = prefix.trim_end();
        let mut suggestions = argument_suggestions(state, command);
        suggestions.retain(|suggestion| suggestion.insert.starts_with(prefix));
        if prefix != command {
            if matches!(command, "/retry" | "/git") {
                if let Some(index) = suggestions
                    .iter()
                    .position(|suggestion| suggestion.insert == prefix)
                {
                    let exact = suggestions.remove(index);
                    suggestions.insert(0, exact);
                }
            } else {
                suggestions.retain(|suggestion| suggestion.insert != prefix);
            }
        }
        return suggestions;
    }
    SLASH_COMMANDS
        .iter()
        .filter(|(command, _)| command.starts_with(input))
        .map(|(command, description)| CommandSuggestion {
            insert: (*command).to_string(),
            description: (*description).to_string(),
            replace: None,
        })
        .collect()
}

fn push_suggestion(
    suggestions: &mut Vec<CommandSuggestion>,
    command: &str,
    value: &str,
    description: impl Into<String>,
) {
    suggestions.push(CommandSuggestion {
        replace: None,
        insert: format!("{command} {value}"),
        description: description.into(),
    });
}

fn turn_choices(state: &TuiState, role: Option<&str>, limit: usize) -> Vec<i64> {
    let mut turns = Vec::new();
    for message in state.history.iter().rev() {
        if message.turn <= 0 || role.is_some_and(|role| message.role != role) {
            continue;
        }
        if !turns.contains(&message.turn) {
            turns.push(message.turn);
            if turns.len() == limit {
                break;
            }
        }
    }
    turns
}

fn retry_choices(
    state: &TuiState,
    store: &Arc<Mutex<BatonStore>>,
) -> std::result::Result<Vec<RetryChoice>, String> {
    let (current_provider, current_model, cwd, session, turns) = {
        let guard = store.lock().unwrap();
        let thread = guard
            .get_thread(&state.thread.id)
            .map_err(|error| format!("cannot read retry thread: {error}"))?
            .ok_or_else(|| "the current thread no longer exists".to_string())?;
        let current_provider = thread.current_provider;
        let session = guard
            .get_provider_session(&state.thread.id, current_provider)
            .map_err(|error| format!("cannot read retry session: {error}"))?;
        let turns = guard
            .list_retryable_turns(&state.thread.id)
            .map_err(|error| format!("cannot read retry history: {error}"))?;
        (
            current_provider,
            thread.current_model,
            thread.cwd,
            session,
            turns,
        )
    };
    let effective_model = current_model.clone().unwrap_or_else(|| {
        resolve_config(&state.home, std::path::Path::new(&cwd))
            .for_provider(current_provider)
            .model
            .clone()
    });
    Ok(turns
        .into_iter()
        .map(|turn| {
            let same_provider = turn.provider == current_provider.into();
            RetryChoice {
                turn: turn.turn,
                phase: turn.phase,
                provider: turn.provider,
                model: turn.model,
                error_preview: turn.error_preview,
                message_id: turn.message_id,
                prompt_preview: turn.prompt_preview,
                prompt_len: turn.prompt_len,
                same_provider,
                current_provider: current_provider.into(),
                current_provider_id: current_provider,
                current_model: current_model.clone(),
                effective_model: effective_model.clone(),
                permission_mode: state.permission_mode,
                native_session_id: same_provider
                    .then(|| session.as_ref().map(|row| row.native_session_id.clone()))
                    .flatten(),
                session_covered_turn: same_provider
                    .then(|| session.as_ref().map(|row| row.covered_turn))
                    .flatten(),
            }
        })
        .collect())
}

fn retry_preview(input: &str, limit: usize) -> String {
    crate::sanitize::sanitize_terminal_text(input)
        .chars()
        .map(|character| match character {
            '\n' | '\t' => ' ',
            character => character,
        })
        .take(limit)
        .collect()
}

fn is_exact_retry_turn(input: &str) -> bool {
    let Some(turn) = input.trim().strip_prefix("/retry ") else {
        return false;
    };
    !turn.is_empty() && !turn.contains(char::is_whitespace) && turn.parse::<i64>().is_ok()
}

/// True when the typed line already names something a handler acts on. Enter
/// must run such a line instead of rewriting it into the first completion:
/// `/auth codex` is a billing query, and completing it to
/// `/auth codex subscription` would change state on the next Enter.
fn is_complete_command(input: &str) -> bool {
    let mut parts = input.split_whitespace();
    match (parts.next(), parts.next(), parts.next()) {
        (Some("/auth" | "/switch"), Some(value), None) => ProviderId::parse(value).is_some(),
        _ => false,
    }
}

fn assistant_reply_count(state: &TuiState) -> usize {
    state
        .history
        .iter()
        .filter(|message| message.role == "assistant")
        .count()
}

fn command_usage(input: &str) -> Option<&'static str> {
    let space = input.find(' ')?;
    let command = &input[..space];
    let action = input[space + 1..]
        .split_whitespace()
        .next()
        .unwrap_or_default();
    match (command, action) {
        ("/switch", _) => Some("switch <provider> [model]"),
        ("/model", _) => Some("model <id>"),
        ("/effort", _) => Some("effort default|low|medium|high|xhigh|max"),
        ("/mode", _) => Some("mode default|acceptEdits|bypassPermissions|plan"),
        ("/auth", _) => Some("auth <provider> subscription|api"),
        ("/new", _) => Some("new [title]"),
        ("/fork", _) => Some("fork [--turn N] [title]"),
        ("/worktree", _) => Some("worktree [title]"),
        ("/task", _) => Some("task [issue number]"),
        ("/open", _) => Some("open <thread id prefix>"),
        ("/files", _) => Some("files [--ignored] [query] [:<line>]"),
        ("/grep", _) => Some("grep [--case|--case-sensitive] [--word] [--regex] <query>"),
        ("/pin", "move") => Some("pin move <id> up or down"),
        ("/review", _) => Some("review [turn]"),
        ("/diff", _) => Some("diff [turn]"),
        ("/rewind", _) => Some("rewind [--native]"),
        ("/retry", _) => Some("retry <turn>"),
        ("/goal", _) => Some("goal pause|resume|clear|<done criteria>"),
        ("/find", _) => Some("find <text>"),
        ("/multi", _) => Some("multi [--worktrees] [provider ...] <prompt>"),
        ("/orchestrate", _) => Some("orchestrate on|off|--plan-only|<goal>"),
        ("/runs", _) => Some("runs --all|<run id>"),
        ("/commands", _) => Some("commands [turn]"),
        ("/agents", _) => Some("agents (no arguments)"),
        ("/git", "review") => Some("git review approve|request-changes|comment [body]"),
        ("/git", "merge") => Some("git merge squash|merge|rebase"),
        ("/git", _) => Some(
            "git status|commit [--staged] [message]|push|checks|pr [title]|review [action] [body]|merge [method]",
        ),
        ("/queue", _) => Some("queue [send <n> | edit <n> <text> | move <from> <to> | clear]"),
        ("/mcp", "add") => Some("mcp add <name> <command> [args...]"),
        ("/mcp", "remove") => Some("mcp remove <name>"),
        ("/mcp", _) => Some("mcp list|add|remove|sync"),
        ("/copy", _) => Some("copy [reply number, 1 = latest]"),
        ("/help", _) => Some("help [all]"),
        ("/status", _) => Some("status (no arguments)"),
        ("/activity", _) => Some("activity (no arguments)"),
        ("/roles", _) => Some("roles (no arguments)"),
        ("/threads", _) => Some("threads (no arguments)"),
        ("/inbox", _) => Some("inbox (no arguments)"),
        ("/usage", _) => Some("usage (no arguments)"),
        ("/checkpoints", _) => Some("checkpoints (no arguments)"),
        ("/turns", _) => Some("turns (no arguments)"),
        ("/memory", _) => Some("memory (no arguments)"),
        ("/compact", _) => Some("compact (no arguments)"),
        ("/context", _) => Some("context (no arguments)"),
        ("/init", _) => Some("init (no arguments)"),
        ("/export", _) => Some("export (no arguments)"),
        ("/settings", _) => Some("settings (no arguments)"),
        ("/skills", _) => Some("skills (no arguments)"),
        ("/clear", _) => Some("clear (no arguments)"),
        ("/quit", _) => Some("quit (no arguments)"),
        ("/exit", _) => Some("exit (no arguments)"),
        _ => None,
    }
}

fn argument_suggestions(state: &TuiState, command: &str) -> Vec<CommandSuggestion> {
    let mut suggestions = Vec::new();
    match command {
        "/switch" => {
            for provider in PROVIDERS {
                push_suggestion(
                    &mut suggestions,
                    command,
                    provider.as_str(),
                    format!("single harness: {provider}"),
                );
                for model in crate::models::catalog(provider) {
                    push_suggestion(
                        &mut suggestions,
                        command,
                        &format!("{} {model}", provider.as_str()),
                        format!("switch to {provider}/{model}"),
                    );
                }
            }
        }
        "/model" => {
            let provider = state.thread.current_provider;
            let mut seen = Vec::new();
            for model in crate::models::catalog(provider).iter().copied() {
                seen.push(model);
                push_suggestion(
                    &mut suggestions,
                    command,
                    model,
                    format!("set {provider} model"),
                );
            }
            if let Some(model) = &state.thread.current_model {
                if !seen.contains(&model.as_str()) {
                    push_suggestion(&mut suggestions, command, model, "current thread model");
                }
            }
        }
        "/effort" => {
            for effort in EFFORT_VALUES {
                push_suggestion(
                    &mut suggestions,
                    command,
                    effort,
                    if effort == "default" {
                        "clear thread effort".to_string()
                    } else {
                        format!("reasoning effort {effort}")
                    },
                );
            }
        }
        "/mode" => {
            for mode in PERMISSION_MODE_VALUES {
                push_suggestion(
                    &mut suggestions,
                    command,
                    mode,
                    format!("permission mode {mode}"),
                );
            }
        }
        "/auth" => {
            for provider in PROVIDERS {
                for mode in ["subscription", "api"] {
                    push_suggestion(
                        &mut suggestions,
                        command,
                        &format!("{} {mode}", provider.as_str()),
                        format!("{provider} billing {mode}"),
                    );
                }
            }
        }
        "/goal" => {
            for action in ["pause", "resume", "clear"] {
                push_suggestion(&mut suggestions, command, action, format!("goal {action}"));
            }
        }
        "/files" => {
            let rest = state.input.strip_prefix("/files ").unwrap_or_default();
            if rest.starts_with('-') {
                push_suggestion(
                    &mut suggestions,
                    command,
                    "--ignored",
                    "include gitignored files; build output and secrets can appear",
                );
            }
        }
        "/grep" => {
            let rest = state.input.strip_prefix("/grep ").unwrap_or_default();
            if rest.starts_with('-') {
                for (flag, description) in [
                    ("--case", "match case exactly"),
                    ("--case-sensitive", "match case exactly"),
                    ("--word", "match whole words"),
                    ("--regex", "treat the query as a regex"),
                ] {
                    push_suggestion(&mut suggestions, command, flag, description);
                }
            }
        }
        "/multi" => {
            push_suggestion(
                &mut suggestions,
                command,
                "--worktrees",
                "isolated orchestration workers",
            );
            for provider in PROVIDERS {
                push_suggestion(
                    &mut suggestions,
                    command,
                    provider.as_str(),
                    format!("include {provider}"),
                );
            }
        }
        "/orchestrate" => {
            for (action, description) in [
                ("on", "enable orchestrate mode"),
                ("off", "switch to single-harness mode"),
                ("--plan-only", "preview the plan without starting workers"),
            ] {
                push_suggestion(&mut suggestions, command, action, description);
            }
        }
        "/runs" => {
            push_suggestion(&mut suggestions, command, "--all", "include archived runs");
            let runs = state
                .store
                .lock()
                .unwrap()
                .list_orchestration_runs(10)
                .unwrap_or_default();
            for run in runs {
                let id = run.id[..8.min(run.id.len())].to_string();
                let archived = if run.archived_at.is_some() {
                    " (archived)"
                } else {
                    ""
                };
                push_suggestion(
                    &mut suggestions,
                    command,
                    &id,
                    format!("open {} run: {}{archived}", run.status, run.goal),
                );
            }
        }
        "/git" if state.input.starts_with("/git merge ") => {
            for (method, description) in [
                ("squash", "squash the pull request commits into one"),
                ("merge", "create a merge commit"),
                ("rebase", "rebase the pull request commits onto the base"),
            ] {
                push_suggestion(&mut suggestions, command, method, description);
            }
        }
        "/git" if state.input.starts_with("/git review ") => {
            for (action, description) in [
                ("approve", "approve the current pull request"),
                ("request-changes", "request changes with a body"),
                ("comment", "leave a comment with a body"),
            ] {
                push_suggestion(&mut suggestions, command, action, description);
            }
        }
        "/git" => {
            for (action, description) in [
                ("status", "show branch, upstream, and changed files"),
                ("commit", "commit all changes in the repository"),
                ("commit --staged", "commit only staged changes"),
                ("push", "push the current branch to a remote"),
                ("checks", "read the current pull request checks"),
                (
                    "pr",
                    "open a pull request with a generated or supplied title",
                ),
                (
                    "review",
                    "approve, request changes on, or comment on the current pull request",
                ),
                (
                    "merge",
                    "merge the current pull request with a chosen method",
                ),
            ] {
                push_suggestion(&mut suggestions, command, action, description);
            }
        }
        "/queue" => {
            push_suggestion(
                &mut suggestions,
                command,
                "clear",
                "remove all queued follow-ups",
            );
            for index in 1..=state.queued_messages.len().min(10) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("send {index}"),
                    format!("send queued item {index} now"),
                );
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("edit {index}"),
                    format!("edit queued item {index}"),
                );
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("move {index}"),
                    format!("move queued item {index}"),
                );
            }
        }
        "/copy" => {
            for index in 1..=assistant_reply_count(state).min(10) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &index.to_string(),
                    format!("assistant reply {index} from the end"),
                );
            }
        }
        "/mcp" => {
            for (action, description) in [
                ("list", "list configured servers"),
                ("add", "add a server"),
                ("remove", "remove a server"),
                ("sync", "sync to all harnesses"),
            ] {
                push_suggestion(&mut suggestions, command, action, description);
            }
            let registry = crate::sync::load_mcp_registry(&state.home);
            for name in registry.servers.keys().take(10) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("remove {name}"),
                    format!("remove MCP server {name}"),
                );
            }
        }
        "/fork" => {
            push_suggestion(&mut suggestions, command, "--turn", "fork through a turn");
            for turn in turn_choices(state, None, 5) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("--turn {turn}"),
                    format!("fork through turn {turn}"),
                );
            }
        }
        "/review" => {
            for turn in turn_choices(state, Some("diff"), 6) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &turn.to_string(),
                    format!("review turn {turn}"),
                );
            }
        }
        "/commands" => {
            for turn in turn_choices(state, Some("tool"), 6) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &turn.to_string(),
                    format!("inspect turn {turn}"),
                );
            }
        }
        "/diff" => {
            let checkpoints = state
                .store
                .lock()
                .unwrap()
                .list_checkpoints(&state.thread.id)
                .unwrap_or_default();
            for checkpoint in checkpoints.into_iter().rev().take(6) {
                push_suggestion(
                    &mut suggestions,
                    command,
                    &checkpoint.turn.to_string(),
                    format!("diff turn {} against the working tree", checkpoint.turn),
                );
            }
        }
        "/rewind" => {
            push_suggestion(
                &mut suggestions,
                command,
                "--native",
                "use native provider rewind",
            );
        }
        "/retry" => {
            for choice in retry_choices(state, &state.store).unwrap_or_default() {
                let preview = retry_preview(&choice.prompt_preview, 60);
                push_suggestion(
                    &mut suggestions,
                    command,
                    &choice.turn.to_string(),
                    format!("{} · {preview}", choice.phase.as_str()),
                );
            }
        }
        "/help" => {
            push_suggestion(&mut suggestions, command, "all", "show every command");
        }
        "/open" => {
            let threads = state
                .store
                .lock()
                .unwrap()
                .list_threads_display(None)
                .unwrap_or_default();
            for thread in threads {
                let id = thread.id[..8.min(thread.id.len())].to_string();
                push_suggestion(&mut suggestions, command, &id, thread.title);
            }
        }
        "/pin" => {
            let threads = state
                .store
                .lock()
                .unwrap()
                .list_threads_for_path_display(std::path::Path::new(&state.thread.cwd))
                .unwrap_or_default();
            push_suggestion(
                &mut suggestions,
                command,
                "move",
                "move a pinned thread up or down",
            );
            for thread in &threads {
                let id = thread.id[..8.min(thread.id.len())].to_string();
                let action = if thread.pinned { "unpin" } else { "pin" };
                push_suggestion(
                    &mut suggestions,
                    command,
                    &id,
                    format!("{action} {}", thread.title),
                );
            }
            for thread in threads.iter().filter(|thread| thread.pinned) {
                let id = thread.id[..8.min(thread.id.len())].to_string();
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("move {id} up"),
                    format!("move {} up", thread.title),
                );
                push_suggestion(
                    &mut suggestions,
                    command,
                    &format!("move {id} down"),
                    format!("move {} down", thread.title),
                );
            }
        }
        _ => {}
    }
    suggestions
}

fn resolve_project_thread(
    store: &BatonStore,
    cwd: &str,
    thread_id: &str,
) -> std::result::Result<ThreadRow, String> {
    let matches = store
        .list_threads_for_path(std::path::Path::new(cwd))
        .unwrap_or_default()
        .into_iter()
        .filter(|thread| thread.id == thread_id || thread.id.starts_with(thread_id))
        .collect::<Vec<_>>();
    match matches.len() {
        0 => Err(format!("no thread in this project matches \"{thread_id}\"")),
        1 => Ok(matches.into_iter().next().unwrap()),
        count => Err(format!(
            "\"{thread_id}\" matches {count} threads; use more characters"
        )),
    }
}

fn toggle_thread_pin_by_id(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    thread_id: &str,
) -> Option<bool> {
    let thread = {
        let guard = store.lock().unwrap();
        match resolve_project_thread(&guard, &state.thread.cwd, thread_id) {
            Ok(thread) => thread,
            Err(notice) => {
                state.notice = Some(notice);
                return None;
            }
        }
    };
    let pinned = !thread.pinned;
    if let Err(error) = store.lock().unwrap().set_thread_pinned(&thread.id, pinned) {
        state.notice = Some(format!("cannot update pin: {error}"));
        return None;
    }
    if state.thread.id == thread.id {
        state.thread.pinned = pinned;
    }
    state.notice = Some(format!(
        "{} {}",
        if pinned { "pinned" } else { "unpinned" },
        thread.title
    ));
    Some(pinned)
}

fn move_pinned_thread(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    thread_id: &str,
    direction: &str,
) -> Option<()> {
    let up = match direction.to_ascii_lowercase().as_str() {
        "up" => true,
        "down" => false,
        _ => {
            state.notice = Some("use /pin move <id> up or down".into());
            return None;
        }
    };
    let (thread, outcome) = perform_pin_move(state, store, thread_id, up)?;
    if outcome != PinMoveOutcome::Moved {
        return None;
    }
    let threads = project_thread_choices(state, store);
    let selected = threads
        .iter()
        .position(|choice| choice.full_id == thread.id)
        .unwrap_or(0);
    state.overlay = Overlay::ThreadPicker {
        selected,
        threads,
        action: ThreadPickerAction::Pin,
    };
    Some(())
}

fn perform_pin_move(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    thread_id: &str,
    up: bool,
) -> Option<(ThreadRow, PinMoveOutcome)> {
    let thread = {
        let guard = store.lock().unwrap();
        match resolve_project_thread(&guard, &state.thread.cwd, thread_id) {
            Ok(thread) => thread,
            Err(notice) => {
                state.notice = Some(notice);
                return None;
            }
        }
    };
    let outcome = store.lock().unwrap().move_thread_pin(
        &thread.id,
        std::path::Path::new(&state.thread.cwd),
        up,
    );
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            state.notice = Some(format!("cannot move pin: {error}"));
            return None;
        }
    };
    match outcome {
        PinMoveOutcome::Moved => {}
        PinMoveOutcome::NotPinned => {
            state.notice = Some(format!("pin {} before moving it", thread.title));
            return None;
        }
        PinMoveOutcome::AlreadyFirst | PinMoveOutcome::AlreadyLast => {
            state.notice = Some(format!(
                "{} is already {} among pinned threads",
                thread.title,
                if up { "first" } else { "last" }
            ));
            return None;
        }
        PinMoveOutcome::NotFound => {
            state.notice = Some(format!("cannot find thread {}", thread.title));
            return None;
        }
    }
    state.notice = Some(format!(
        "moved {} {}",
        thread.title,
        if up { "up" } else { "down" }
    ));
    Some((thread, outcome))
}

fn reorder_selected_pin(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    selected: usize,
    threads: Vec<ThreadChoice>,
    up: bool,
) {
    let Some(thread_id) = threads.get(selected).map(|choice| choice.full_id.clone()) else {
        state.overlay = Overlay::ThreadPicker {
            selected,
            threads,
            action: ThreadPickerAction::Pin,
        };
        return;
    };
    let Some((thread, outcome)) = perform_pin_move(state, store, &thread_id, up) else {
        state.overlay = Overlay::ThreadPicker {
            selected,
            threads,
            action: ThreadPickerAction::Pin,
        };
        return;
    };
    if outcome == PinMoveOutcome::Moved {
        let threads = project_thread_choices(state, store);
        let selected = threads
            .iter()
            .position(|choice| choice.full_id == thread.id)
            .unwrap_or(selected);
        state.overlay = Overlay::ThreadPicker {
            selected,
            threads,
            action: ThreadPickerAction::Pin,
        };
    } else {
        state.overlay = Overlay::ThreadPicker {
            selected,
            threads,
            action: ThreadPickerAction::Pin,
        };
    }
}

fn prepare_editor_open(
    cwd: &str,
    path: &str,
    line: Option<u64>,
) -> Result<PendingEditorOpen, String> {
    let editor = crate::files::editor_from_env().ok_or_else(|| {
        "no editor configured; set VISUAL or EDITOR before launching from a picker".to_string()
    })?;
    let target =
        crate::files::resolve_project_file(std::path::Path::new(cwd), std::path::Path::new(path))
            .map_err(|error| error.to_string())?;
    let command = crate::files::build_open_command_at_line(&editor, &target, line)
        .map_err(|error| error.to_string())?;
    if crate::doctor::find_executable(&command.program).is_none() {
        return Err(format!(
            "editor {} is not on PATH; set VISUAL or EDITOR to an installed editor",
            command.program
        ));
    }
    let label = match line {
        Some(line) => format!("{path}:{line}"),
        None => path.to_string(),
    };
    let label = crate::sanitize::sanitize_terminal_text(&label).into_owned();
    Ok(PendingEditorOpen { command, label })
}

fn launch_picker_editor(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    surface: &str,
    path: &str,
    line: Option<u64>,
) -> bool {
    match prepare_editor_open(&state.thread.cwd, path, line) {
        Ok(open) => {
            let project = crate::files::recent_project_key(&state.thread.cwd);
            let _ = store.lock().unwrap().record_recent_file(&project, path);
            state.notice = Some(format!("opening {}", open.label));
            state.pending_editor_open = Some(open);
            true
        }
        Err(error) => {
            state.notice = Some(
                crate::sanitize::sanitize_terminal_text(&format!("{surface}: {error}"))
                    .into_owned(),
            );
            false
        }
    }
}

fn prepare_absolute_editor_open(
    path: &std::path::Path,
    line: Option<u64>,
) -> std::result::Result<PendingEditorOpen, String> {
    let editor = crate::files::editor_from_env().ok_or_else(|| {
        "no editor configured; set VISUAL or EDITOR before opening memory".to_string()
    })?;
    let command = crate::files::build_open_command_at_line(&editor, path, line)
        .map_err(|error| error.to_string())?;
    if crate::doctor::find_executable(&command.program).is_none() {
        return Err(format!(
            "editor {} is not on PATH; set VISUAL or EDITOR to an installed editor",
            command.program
        ));
    }
    let label = crate::sanitize::sanitize_terminal_text(&path.display().to_string()).into_owned();
    Ok(PendingEditorOpen { command, label })
}

fn open_memory_picker(state: &mut TuiState, selected: usize) {
    let listing = crate::memory_files::discover(
        std::path::Path::new(&state.thread.cwd),
        &state.memory_environment,
    );
    let selected = selected.min(listing.row_count().saturating_sub(1));
    state.overlay = Overlay::MemoryPicker {
        selected,
        listing: Box::new(listing),
    };
}

fn apply_memory_action(
    state: &mut TuiState,
    selected: usize,
    listing: crate::memory_files::MemoryListing,
) {
    let Some((_, row)) = listing.row(selected) else {
        return;
    };
    match row.action.clone() {
        crate::memory_files::MemoryAction::ToggleAutoMemory => {
            if !listing.auto_memory.can_toggle {
                let reason = listing
                    .auto_memory
                    .read_only_reason
                    .as_deref()
                    .unwrap_or("this session cannot change auto memory");
                state.notice = Some(
                    crate::sanitize::sanitize_terminal_text(&format!(
                        "auto-memory is read-only: {reason}"
                    ))
                    .into_owned(),
                );
                state.overlay = Overlay::MemoryPicker {
                    selected,
                    listing: Box::new(listing),
                };
                return;
            }
            let desired = !listing.auto_memory.user_enabled.unwrap_or(true);
            match crate::memory_files::toggle_auto_memory(&state.memory_environment, desired) {
                Ok(path) => {
                    let refreshed = crate::memory_files::discover(
                        std::path::Path::new(&state.thread.cwd),
                        &state.memory_environment,
                    );
                    let effective = refreshed.auto_memory.enabled;
                    let mut notice = format!(
                        "auto-memory user setting {} · saved in {}",
                        if desired { "on" } else { "off" },
                        path.display()
                    );
                    if effective != desired {
                        notice.push_str(&format!(
                            " · effective {} from {}",
                            if effective { "on" } else { "off" },
                            refreshed.auto_memory.enabled_source
                        ));
                    }
                    state.notice =
                        Some(crate::sanitize::sanitize_terminal_text(&notice).into_owned());
                    let selected = selected.min(refreshed.row_count().saturating_sub(1));
                    state.overlay = Overlay::MemoryPicker {
                        selected,
                        listing: Box::new(refreshed),
                    };
                }
                Err(error) => {
                    state.notice = Some(
                        crate::sanitize::sanitize_terminal_text(&format!(
                            "cannot update auto-memory: {error}"
                        ))
                        .into_owned(),
                    );
                    state.overlay = Overlay::MemoryPicker {
                        selected,
                        listing: Box::new(listing),
                    };
                }
            }
        }
        crate::memory_files::MemoryAction::OpenFile { path } => {
            let open = match prepare_absolute_editor_open(&path, None) {
                Ok(open) => open,
                Err(error) => {
                    state.notice = Some(
                        crate::sanitize::sanitize_terminal_text(&format!("memory: {error}"))
                            .into_owned(),
                    );
                    state.overlay = Overlay::MemoryPicker {
                        selected,
                        listing: Box::new(listing),
                    };
                    return;
                }
            };
            if let Err(error) = crate::memory_files::ensure_memory_file(&path) {
                state.notice = Some(
                    crate::sanitize::sanitize_terminal_text(&format!(
                        "cannot create memory file: {error}"
                    ))
                    .into_owned(),
                );
                state.overlay = Overlay::MemoryPicker {
                    selected,
                    listing: Box::new(listing),
                };
                return;
            }
            state.notice = Some(format!("opening {}", open.label));
            state.pending_editor_open = Some(open);
            state.overlay = Overlay::None;
        }
        crate::memory_files::MemoryAction::OpenFolder { path } => {
            let open = match prepare_absolute_editor_open(&path, None) {
                Ok(open) => open,
                Err(error) => {
                    state.notice = Some(
                        crate::sanitize::sanitize_terminal_text(&format!("memory: {error}"))
                            .into_owned(),
                    );
                    state.overlay = Overlay::MemoryPicker {
                        selected,
                        listing: Box::new(listing),
                    };
                    return;
                }
            };
            if let Err(error) = crate::memory_files::ensure_memory_dir(&path) {
                state.notice = Some(
                    crate::sanitize::sanitize_terminal_text(&format!(
                        "cannot create auto-memory folder: {error}"
                    ))
                    .into_owned(),
                );
                state.overlay = Overlay::MemoryPicker {
                    selected,
                    listing: Box::new(listing),
                };
                return;
            }
            state.notice = Some(format!("opening {}", open.label));
            state.pending_editor_open = Some(open);
            state.overlay = Overlay::None;
        }
    }
}

fn git_open_work(
    state: &TuiState,
    store: &Arc<Mutex<BatonStore>>,
    root: &std::path::Path,
) -> Option<String> {
    if state.orchestration_pending {
        return Some("orchestration is starting".to_string());
    }
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let threads = match store.lock().unwrap().list_threads(None) {
        Ok(threads) => threads,
        Err(error) => return Some(format!("cannot inspect threads: {error}")),
    };
    for thread in threads {
        let cwd = std::path::Path::new(&thread.cwd);
        let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        if !cwd.starts_with(&root) {
            continue;
        }
        let work = match store.lock().unwrap().thread_open_work(&thread.id) {
            Ok(work) => work,
            Err(error) => {
                return Some(format!("cannot inspect thread {}: {error}", thread.id));
            }
        };
        if let Some(work) = work {
            return Some(format!("thread {} has {work:?} open", thread.id));
        }
    }
    None
}

fn open_git_picker(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>) {
    match crate::git_workflow::inspect(std::path::Path::new(&state.thread.cwd)) {
        Ok(status) => {
            let blocked = git_open_work(state, store, &status.root);
            state.overlay = Overlay::GitPicker {
                selected: 0,
                status: Box::new(status),
                blocked,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
        }
    }
}

fn open_git_confirm(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    mode: crate::git_workflow::CommitMode,
    message: Option<&str>,
) {
    let cwd = std::path::Path::new(&state.thread.cwd);
    let root = match crate::git_workflow::inspect(cwd) {
        Ok(status) => status.root,
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
            return;
        }
    };
    if let Some(reason) = git_open_work(state, store, &root) {
        state.notice = Some(git_line(&format!(
            "git: {reason}; wait for it before committing"
        )));
        return;
    }
    match crate::git_workflow::plan_commit(cwd, mode, message) {
        Ok(plan) => {
            state.overlay = Overlay::GitConfirm {
                plan: Box::new(plan),
                scroll: 0,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
            open_git_picker(state, store);
        }
    }
}

fn open_git_status(state: &mut TuiState) {
    match crate::git_workflow::inspect(std::path::Path::new(&state.thread.cwd)) {
        Ok(status) => {
            state.overlay = Overlay::GitStatus {
                status: Box::new(status),
                scroll: 0,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
        }
    }
}

fn apply_git_picker(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    selected: usize,
    status: crate::git_workflow::GitStatus,
) {
    match selected {
        0 => open_git_status(state),
        1 | 2 => {
            if let Some(reason) = git_open_work(state, store, &status.root) {
                state.notice = Some(git_line(&format!(
                    "git: {reason}; wait for it before committing"
                )));
                state.overlay = Overlay::GitPicker {
                    selected,
                    status: Box::new(status),
                    blocked: Some(reason),
                };
                return;
            }
            let mode = if selected == 1 {
                crate::git_workflow::CommitMode::All
            } else {
                crate::git_workflow::CommitMode::Staged
            };
            open_git_confirm(state, store, mode, None);
        }
        3 => open_git_push_picker(state, store),
        4 => open_git_checks(state),
        5 => open_git_pr_confirm(state, store, None),
        6 => {
            state.overlay = Overlay::GitReviewPicker { selected: 0 };
        }
        7 => {
            state.overlay = Overlay::GitMergePicker { selected: 0 };
        }
        _ => state.overlay = Overlay::None,
    }
}

fn open_git_checks(state: &mut TuiState) {
    match crate::git_workflow::checks(std::path::Path::new(&state.thread.cwd)) {
        Ok(report) => {
            state.overlay = Overlay::GitChecks {
                report: Box::new(report),
                scroll: 0,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git checks: {error}")));
        }
    }
}

fn open_git_pr_confirm(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, title: Option<&str>) {
    state.overlay = Overlay::None;
    let cwd = std::path::Path::new(&state.thread.cwd);
    let root = match crate::git_workflow::inspect(cwd) {
        Ok(status) => status.root,
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
            return;
        }
    };
    if let Some(reason) = git_open_work(state, store, &root) {
        state.notice = Some(git_line(&format!(
            "git: {reason}; wait for it before opening a pull request"
        )));
        return;
    }
    match crate::git_workflow::plan_pr(cwd, title) {
        Ok(plan) => {
            state.overlay = Overlay::GitPrConfirm {
                plan: Box::new(plan),
                scroll: 0,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
            open_git_picker(state, store);
        }
    }
}

fn open_git_merge_confirm(state: &mut TuiState, method: crate::git_workflow::PrMergeMethod) {
    match crate::git_workflow::plan_merge(std::path::Path::new(&state.thread.cwd), method) {
        Ok(plan) => {
            state.overlay = Overlay::GitMergeConfirm {
                plan: Box::new(plan),
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git merge: {error}")));
            if !matches!(state.overlay, Overlay::GitMergePicker { .. }) {
                state.overlay = Overlay::GitMergePicker { selected: 0 };
            }
        }
    }
}

fn create_git_merge(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    plan: crate::git_workflow::PrMergePlan,
) {
    match crate::git_workflow::merge(&plan) {
        Ok(()) => {
            state.notice = Some(git_line(&format!(
                "merged pull request #{} ({} method) · {}",
                plan.number,
                plan.method.as_str(),
                plan.url
            )));
            state.overlay = Overlay::None;
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git merge failed: {error}")));
            open_git_picker(state, store);
        }
    }
}

fn open_git_review_confirm(
    state: &mut TuiState,
    action: crate::git_workflow::PrReviewAction,
    body: Option<&str>,
) {
    match crate::git_workflow::plan_review(std::path::Path::new(&state.thread.cwd), action, body) {
        Ok(plan) => {
            state.overlay = Overlay::GitReviewConfirm {
                plan: Box::new(plan),
                scroll: 0,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git review: {error}")));
            if !matches!(state.overlay, Overlay::GitReviewPicker { .. }) {
                state.overlay = Overlay::GitReviewPicker { selected: 0 };
            }
        }
    }
}

fn create_git_review(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    plan: crate::git_workflow::PrReviewPlan,
) {
    match crate::git_workflow::review(&plan) {
        Ok(()) => {
            let notice = match plan.action {
                crate::git_workflow::PrReviewAction::Approve => {
                    format!("approved pull request #{}", plan.number)
                }
                crate::git_workflow::PrReviewAction::RequestChanges => {
                    format!("requested changes on pull request #{}", plan.number)
                }
                crate::git_workflow::PrReviewAction::Comment => {
                    format!("commented on pull request #{}", plan.number)
                }
            };
            state.notice = Some(git_line(&format!("{notice} · {}", plan.url)));
            state.overlay = Overlay::None;
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git review failed: {error}")));
            open_git_picker(state, store);
        }
    }
}

fn create_git_pr(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    plan: crate::git_workflow::PullRequestPlan,
) {
    if let Some(reason) = git_open_work(state, store, &plan.root) {
        state.notice = Some(git_line(&format!(
            "git: {reason}; wait for it before opening a pull request"
        )));
        open_git_picker(state, store);
        return;
    }
    match crate::git_workflow::create_pr(&plan) {
        Ok(outcome) => {
            let number = outcome
                .number
                .map(|number| format!(" #{number}"))
                .unwrap_or_default();
            state.notice = Some(git_line(&format!(
                "opened pull request{number} · {}",
                outcome.url
            )));
            state.overlay = Overlay::None;
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git pr failed: {error}")));
            open_git_picker(state, store);
        }
    }
}

fn commit_git_plan(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    plan: crate::git_workflow::CommitPlan,
) {
    if let Some(reason) = git_open_work(state, store, &plan.root) {
        state.notice = Some(git_line(&format!(
            "git: {reason}; wait for it before committing"
        )));
        open_git_picker(state, store);
        return;
    }
    match crate::git_workflow::commit(&plan) {
        Ok(outcome) => {
            state.notice = Some(git_line(&format!(
                "committed {} · {} file(s) · {}",
                outcome.sha, outcome.files, outcome.message
            )));
            state.overlay = Overlay::None;
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git commit failed: {error}")));
            open_git_picker(state, store);
        }
    }
}

fn open_git_push_picker(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>) {
    state.overlay = Overlay::None;
    let cwd = std::path::Path::new(&state.thread.cwd);
    let status = match crate::git_workflow::inspect(cwd) {
        Ok(status) => status,
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
            return;
        }
    };
    if let Some(reason) = git_open_work(state, store, &status.root) {
        state.notice = Some(git_line(&format!(
            "git: {reason}; wait for it before pushing"
        )));
        return;
    }
    match crate::git_workflow::list_push_targets(cwd) {
        Ok(targets) => {
            state.overlay = Overlay::GitPushPicker {
                selected: 0,
                targets,
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
        }
    }
}

fn apply_git_push_picker(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    selected: usize,
    targets: Vec<crate::git_workflow::PushTarget>,
) {
    let Some(target) = targets.get(selected) else {
        state.overlay = Overlay::None;
        return;
    };
    match crate::git_workflow::plan_push(std::path::Path::new(&state.thread.cwd), &target.remote) {
        Ok(plan) => {
            state.overlay = Overlay::GitPushConfirm {
                plan: Box::new(plan),
            };
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git: {error}")));
            open_git_push_picker(state, store);
        }
    }
}

fn push_git_plan(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    plan: crate::git_workflow::PushPlan,
) {
    if let Some(reason) = git_open_work(state, store, &plan.root) {
        state.notice = Some(git_line(&format!(
            "git: {reason}; wait for it before pushing"
        )));
        open_git_push_picker(state, store);
        return;
    }
    match crate::git_workflow::push(&plan) {
        Ok(outcome) => {
            let upstream = if outcome.upstream {
                String::new()
            } else {
                " · upstream unchanged".to_string()
            };
            state.notice = Some(git_line(&format!(
                "pushed {} to {}/{}{upstream}",
                plan.branch, outcome.remote, outcome.remote_branch
            )));
            state.overlay = Overlay::None;
        }
        Err(error) => {
            state.notice = Some(git_line(&format!("git push failed: {error}")));
            open_git_push_picker(state, store);
        }
    }
}

fn open_thread_by_id(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, thread_id: &str) {
    let found = {
        let guard = store.lock().unwrap();
        guard.get_thread(thread_id).ok().flatten().or_else(|| {
            guard
                .list_threads(None)
                .unwrap_or_default()
                .into_iter()
                .find(|thread| thread.id.starts_with(thread_id))
        })
    };
    let Some(thread) = found else {
        state.notice = Some(format!("no thread matches \"{thread_id}\""));
        return;
    };
    state.permission_mode = thread.permission_mode;
    state.goal = thread.goal.clone();
    state.goal_paused = thread.goal_paused;
    state.thread = thread.clone();
    let guard = store.lock().unwrap();
    state.history = guard.list_messages(&thread.id).unwrap_or_default();
    state.queued_messages = guard.list_queued_messages(&thread.id).unwrap_or_default();
    state.branch_label = git_branch_label(std::path::Path::new(&thread.cwd));
    state.diff_output = None;
    state.scroll_offset = 0;
    state.notice = Some(format!("opened {}", thread.title));
    state.overlay = Overlay::None;
}

fn handle_key(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    key: KeyEvent,
) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        if state.running {
            let _ = engine_command_sender.send(EngineCommand::Interrupt {
                thread_id: state.thread.id.clone(),
            });
            state.notice = Some("interrupting...".into());
            return;
        }
        if state.orchestration_pending {
            state.orchestration_cancel.store(true, Ordering::Relaxed);
            state.orchestration_cancelling = true;
            state.notice = Some("cancelling orchestration...".into());
            return;
        }
        let now = Instant::now();
        if let Some(armed) = state.exit_armed {
            if now.duration_since(armed) < Duration::from_secs(1) {
                state.quit = true;
                return;
            }
        }
        state.exit_armed = Some(now);
        state.notice = Some("press ctrl+c again to exit".into());
        return;
    }

    if !state.approvals.is_empty() {
        let decision = match key.code {
            KeyCode::Char('y') => Some(ApprovalDecision::Accept),
            KeyCode::Char('a') => Some(ApprovalDecision::AcceptAlways),
            KeyCode::Char('n') => Some(ApprovalDecision::Deny),
            _ => None,
        };
        if let Some(decision) = decision {
            let approval = state.approvals.pop().expect("approval checked above");
            let label = match decision {
                ApprovalDecision::Accept => "accepted once",
                ApprovalDecision::AcceptAlways => "accepted for the session",
                ApprovalDecision::Deny => "denied",
            };
            if approval.respond.send(decision).is_err() {
                state.notice = Some("approval request expired".into());
            } else if state.approvals.is_empty() {
                state.notice = Some(format!("approval {label}"));
            } else {
                state.notice = Some(format!(
                    "approval {label} · {} request(s) still waiting",
                    state.approvals.len()
                ));
            }
        }
        return;
    }

    if let Some(mut multi) = state.multi.take() {
        let mut open_thread = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Up | KeyCode::Char('k') => {
                multi.selected = multi.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !multi.children.is_empty() {
                    multi.selected = (multi.selected + 1).min(multi.children.len() - 1);
                }
            }
            KeyCode::PageUp => {
                multi.selected = multi.selected.saturating_sub(5);
            }
            KeyCode::PageDown => {
                if !multi.children.is_empty() {
                    multi.selected = (multi.selected + 5).min(multi.children.len() - 1);
                }
            }
            KeyCode::Enter => {
                open_thread = multi
                    .children
                    .get(multi.selected)
                    .map(|child| child.thread_id.clone());
            }
            _ => {}
        }
        if let Some(thread_id) = open_thread {
            let thread = store.lock().unwrap().get_thread(&thread_id).unwrap_or(None);
            if let Some(thread) = thread {
                load_thread_state(state, store, thread);
                state.multi = None;
                return;
            }
            state.notice = Some(format!("parallel thread {thread_id} no longer exists"));
        }
        state.multi = Some(multi);
        return;
    }

    if state.review.is_some() {
        handle_review_key(state, store, engine_command_sender, key);
        return;
    }

    if state.activity.is_some() {
        handle_activity_key(state, store, engine_command_sender, key);
        return;
    }

    if state.orchestration_report.is_some() {
        handle_orchestration_key(state, store, key);
        return;
    }

    match std::mem::replace(&mut state.overlay, Overlay::None) {
        Overlay::Help { mut scroll } => {
            let max = help_lines().len().saturating_sub(HELP_VIEW_ROWS);
            let mut keep = true;
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => keep = false,
                KeyCode::Up | KeyCode::Char('k') => scroll = scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => scroll = (scroll + 1).min(max),
                KeyCode::PageUp => scroll = scroll.saturating_sub(HELP_VIEW_ROWS),
                KeyCode::PageDown => scroll = (scroll + HELP_VIEW_ROWS).min(max),
                KeyCode::Home => scroll = 0,
                KeyCode::End => scroll = max,
                _ => {}
            }
            if keep {
                state.overlay = Overlay::Help { scroll };
            }
        }
        Overlay::RewindPicker {
            mut selected,
            native,
        } => {
            let user_messages: Vec<(i64, String)> = state
                .history
                .iter()
                .filter(|message| message.role == "user")
                .map(|message| (message.turn, message.text.clone()))
                .collect();
            match key.code {
                KeyCode::Esc => {}
                KeyCode::Up => {
                    if !user_messages.is_empty() {
                        selected = (selected + user_messages.len() - 1) % user_messages.len();
                        state.overlay = Overlay::RewindPicker { selected, native };
                    } else {
                        state.overlay = Overlay::RewindPicker { selected, native };
                    }
                }
                KeyCode::Down => {
                    if !user_messages.is_empty() {
                        selected = (selected + 1) % user_messages.len();
                        state.overlay = Overlay::RewindPicker { selected, native };
                    } else {
                        state.overlay = Overlay::RewindPicker { selected, native };
                    }
                }
                KeyCode::Enter => {
                    if let Some((turn, text)) = user_messages.get(selected).cloned() {
                        if native {
                            start_native_rewind(state, store, turn, text);
                        } else {
                            apply_rewind(state, store, turn, text);
                        }
                    }
                }
                _ => {
                    state.overlay = Overlay::RewindPicker { selected, native };
                }
            }
        }
        Overlay::RetryPicker {
            mut selected,
            choices,
        } => {
            let mut keep = true;
            match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Up | KeyCode::Char('k') => {
                    if !choices.is_empty() {
                        selected = (selected + choices.len() - 1) % choices.len();
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if !choices.is_empty() {
                        selected = (selected + 1) % choices.len();
                    }
                }
                KeyCode::Enter => {
                    keep = false;
                    if let Some(choice) = choices.get(selected).cloned() {
                        retry_turn(state, store, engine_command_sender, choice);
                    }
                }
                _ => {}
            }
            if keep {
                state.overlay = Overlay::RetryPicker { selected, choices };
            }
        }
        Overlay::AgentsPicker {
            mut selected,
            entries,
        } => {
            let mut keep = true;
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => keep = false,
                KeyCode::Up => {
                    if !entries.is_empty() {
                        selected = (selected + entries.len() - 1) % entries.len();
                    }
                }
                KeyCode::Down => {
                    if !entries.is_empty() {
                        selected = (selected + 1) % entries.len();
                    }
                }
                KeyCode::Enter | KeyCode::Char('y') => {
                    if let Some(entry) = entries.get(selected) {
                        match crate::clipboard::copy(&entry.label) {
                            Ok(()) => {
                                state.notice = Some(format!("copied subagent: {}", entry.label))
                            }
                            Err(error) => {
                                state.notice = Some(format!("cannot copy subagent: {error}"))
                            }
                        }
                    }
                }
                _ => {}
            }
            if keep {
                state.overlay = Overlay::AgentsPicker { selected, entries };
            }
        }
        Overlay::CommandList {
            mut selected,
            mut expanded,
            turn,
        } => {
            let commands = tool_messages(state, turn);
            let mut keep = true;
            match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Up | KeyCode::Char('k') => selected = selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => {
                    if !commands.is_empty() {
                        selected = (selected + 1).min(commands.len() - 1);
                    }
                }
                KeyCode::Enter => expanded = !expanded,
                KeyCode::Char('y') => {
                    if let Some(message) =
                        commands.get(selected.min(commands.len().saturating_sub(1)))
                    {
                        let provider = message.provider.as_deref().unwrap_or("-");
                        match crate::clipboard::copy(&format!(
                            "turn {} · {} · {}",
                            message.turn, provider, message.text
                        )) {
                            Ok(()) => state.notice = Some("tool call copied".into()),
                            Err(error) => {
                                state.notice = Some(format!("cannot copy tool call: {error}"))
                            }
                        }
                    }
                }
                _ => {}
            }
            if keep {
                state.overlay = Overlay::CommandList {
                    selected,
                    expanded,
                    turn,
                };
            }
        }
        Overlay::EffortPicker { mut selected } => {
            let levels = ["default", "low", "medium", "high", "xhigh", "max"];
            let mut keep = true;
            match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Up | KeyCode::Char('k') => {
                    selected = (selected + levels.len() - 1) % levels.len()
                }
                KeyCode::Down | KeyCode::Char('j') => selected = (selected + 1) % levels.len(),
                KeyCode::Enter => {
                    if let Some(level) = levels.get(selected) {
                        handle_command(
                            state,
                            store,
                            engine_command_sender,
                            &format!("/effort {level}"),
                        );
                    }
                    keep = false;
                }
                _ => {}
            }
            if keep {
                state.overlay = Overlay::EffortPicker { selected };
            }
        }
        Overlay::SwitchPicker { mut selected } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + PROVIDERS.len() - 1) % PROVIDERS.len();
                state.overlay = Overlay::SwitchPicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % PROVIDERS.len();
                state.overlay = Overlay::SwitchPicker { selected };
            }
            KeyCode::Enter => {
                if let Some(provider) = PROVIDERS.get(selected).copied() {
                    let resolved =
                        resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
                    let default_model = resolved.for_provider(provider).model.clone();
                    let mut models: Vec<String> = crate::models::catalog(provider)
                        .iter()
                        .map(|model| model.to_string())
                        .collect();
                    if !models.contains(&default_model) {
                        models.insert(0, default_model);
                    }
                    let _ = ensure_persisted(&store.lock().unwrap(), &mut state.thread);
                    state.model_request_id = state.model_request_id.wrapping_add(1);
                    let _ = engine_command_sender.send(EngineCommand::ListModels {
                        thread_id: state.thread.id.clone(),
                        provider,
                        request_id: state.model_request_id,
                    });
                    state.overlay = Overlay::ModelPicker {
                        provider,
                        models,
                        selected: 0,
                        filter: String::new(),
                        switch_mode: true,
                    };
                }
            }
            _ => {
                state.overlay = Overlay::SwitchPicker { selected };
            }
        },
        Overlay::ModelPicker {
            provider,
            models,
            mut selected,
            mut filter,
            switch_mode,
        } => {
            let filtered = model_filter_indices(&models, &filter);
            match key.code {
                KeyCode::Esc => {
                    if filter.is_empty() {
                        return;
                    }
                    filter.clear();
                    selected = 0;
                }
                KeyCode::Left => {
                    state.overlay = Overlay::SwitchPicker { selected: 0 };
                    return;
                }
                KeyCode::Backspace => {
                    filter.pop();
                    selected = 0;
                }
                KeyCode::Char(character)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    filter.push(character);
                    selected = 0;
                }
                KeyCode::Up => {
                    if !filtered.is_empty() {
                        selected = (selected + filtered.len() - 1) % filtered.len();
                    }
                }
                KeyCode::Down => {
                    if !filtered.is_empty() {
                        selected = (selected + 1) % filtered.len();
                    }
                }
                KeyCode::PageUp => {
                    selected = selected.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    if !filtered.is_empty() {
                        selected = (selected + 10).min(filtered.len() - 1);
                    }
                }
                KeyCode::Enter => {
                    if let Some(index) = filtered.get(selected) {
                        if let Some(model) = models.get(*index).cloned() {
                            if switch_mode {
                                perform_switch(state, store, provider, Some(model));
                            } else {
                                set_current_model(state, store, model);
                            }
                            return;
                        }
                    }
                }
                _ => {}
            }
            state.overlay = Overlay::ModelPicker {
                provider,
                models,
                selected,
                filter,
                switch_mode,
            };
        }
        Overlay::SettingsPicker {
            provider,
            mut categories,
            mut category_index,
            mut value_index,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Left | KeyCode::BackTab => {
                if let Some(category) = categories.get(category_index) {
                    if !category.values.is_empty() {
                        value_index =
                            (value_index + category.values.len() - 1) % category.values.len();
                    }
                }
                state.overlay = Overlay::SettingsPicker {
                    provider,
                    categories,
                    category_index,
                    value_index,
                };
            }
            KeyCode::Up => {
                if !categories.is_empty() {
                    category_index = (category_index + categories.len() - 1) % categories.len();
                    value_index = categories
                        .get(category_index)
                        .map(|category| category.current)
                        .unwrap_or(0);
                }
                state.overlay = Overlay::SettingsPicker {
                    provider,
                    categories,
                    category_index,
                    value_index,
                };
            }
            KeyCode::Down => {
                if !categories.is_empty() {
                    category_index = (category_index + 1) % categories.len();
                    value_index = categories
                        .get(category_index)
                        .map(|category| category.current)
                        .unwrap_or(0);
                }
                state.overlay = Overlay::SettingsPicker {
                    provider,
                    categories,
                    category_index,
                    value_index,
                };
            }
            KeyCode::Right | KeyCode::Tab => {
                if let Some(category) = categories.get(category_index) {
                    if !category.values.is_empty() {
                        value_index = (value_index + 1) % category.values.len();
                    }
                }
                state.overlay = Overlay::SettingsPicker {
                    provider,
                    categories,
                    category_index,
                    value_index,
                };
            }
            KeyCode::Enter => {
                if let Some(category) = categories.get_mut(category_index) {
                    if let Some(value) = category.values.get(value_index).cloned() {
                        match category.action {
                            SettingsAction::ReadOnly => {
                                state.notice = Some(format!(
                                    "{provider} {} option: {value} · read-only; edit the harness settings directly",
                                    category.label
                                ));
                            }
                            action => match write_global_setting(state, action, &value) {
                                Ok(notice) => {
                                    category.current = value_index;
                                    state.notice = Some(notice);
                                }
                                Err(error) => state.notice = Some(error),
                            },
                        }
                    }
                }
                state.overlay = Overlay::SettingsPicker {
                    provider,
                    categories,
                    category_index,
                    value_index,
                };
            }
            _ => {
                state.overlay = Overlay::SettingsPicker {
                    provider,
                    categories,
                    category_index,
                    value_index,
                };
            }
        },
        Overlay::McpPicker { mut selected } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + 4 - 1) % 4;
                state.overlay = Overlay::McpPicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 4;
                state.overlay = Overlay::McpPicker { selected };
            }
            KeyCode::Enter => match selected {
                0 => {
                    let registry = sync::load_mcp_registry(&state.home);
                    let lines: Vec<String> = if registry.servers.is_empty() {
                        vec!["no MCP servers configured in baton".to_string()]
                    } else {
                        registry
                            .servers
                            .iter()
                            .map(|(name, server)| {
                                format!("  {name}: {} {}", server.command, server.args.join(" "))
                            })
                            .collect()
                    };
                    state.notice = Some(format!("MCP servers:\n{}", lines.join("\n")));
                }
                1 => {
                    state.notice =
                        Some("usage: /mcp add <name> <command> [args...] (typed command)".into());
                }
                2 => {
                    state.notice = Some("usage: /mcp remove <name> (typed command)".into());
                }
                3 => {
                    let registry = sync::load_mcp_registry(&state.home);
                    match sync::sync_mcp_to_all(&registry) {
                        Ok(results) => {
                            let lines: Vec<String> = results
                                .iter()
                                .map(|(harness, names)| {
                                    format!("  {harness}: {} synced", names.len())
                                })
                                .collect();
                            state.notice = Some(format!("MCP sync complete\n{}", lines.join("\n")));
                        }
                        Err(error) => state.notice = Some(format!("sync failed: {error}")),
                    }
                }
                _ => {}
            },
            _ => {
                state.overlay = Overlay::McpPicker { selected };
            }
        },
        Overlay::RunPicker { selected, runs } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                if !runs.is_empty() {
                    state.overlay = Overlay::RunPicker {
                        selected: (selected + runs.len() - 1) % runs.len(),
                        runs,
                    };
                }
            }
            KeyCode::Down => {
                if !runs.is_empty() {
                    state.overlay = Overlay::RunPicker {
                        selected: (selected + 1) % runs.len(),
                        runs,
                    };
                }
            }
            KeyCode::Enter => {
                if let Some(run) = runs.get(selected) {
                    let result = orchestrate::report_from_rows(
                        &store.lock().unwrap(),
                        std::path::Path::new(&state.thread.cwd),
                        &run.id,
                    );
                    match result {
                        Ok(report) => {
                            state.overlay = Overlay::None;
                            open_run_report(state, report);
                        }
                        Err(error) => {
                            state.notice = Some(format!("cannot open run: {error}"));
                            state.overlay = Overlay::RunPicker { selected, runs };
                        }
                    }
                }
            }
            _ => {
                state.overlay = Overlay::RunPicker { selected, runs };
            }
        },
        Overlay::CopyPicker { selected, replies } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                if !replies.is_empty() {
                    let new_selected = (selected + replies.len() - 1) % replies.len();
                    state.overlay = Overlay::CopyPicker {
                        selected: new_selected,
                        replies,
                    };
                }
            }
            KeyCode::Down => {
                if !replies.is_empty() {
                    let new_selected = (selected + 1) % replies.len();
                    state.overlay = Overlay::CopyPicker {
                        selected: new_selected,
                        replies,
                    };
                }
            }
            KeyCode::Enter => {
                if let Some(reply) = replies.get(selected) {
                    match crate::clipboard::copy(&reply.text) {
                        Ok(()) => {
                            state.notice = Some(format!(
                                "copied assistant reply {} ({} chars)",
                                reply.position,
                                reply.text.chars().count()
                            ));
                            state.overlay = Overlay::None;
                        }
                        Err(error) => {
                            state.notice = Some(format!("cannot copy reply: {error}"));
                            state.overlay = Overlay::CopyPicker { selected, replies };
                        }
                    }
                }
            }
            _ => {
                state.overlay = Overlay::CopyPicker { selected, replies };
            }
        },
        Overlay::SkillsPicker { selected, skills } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                if !skills.is_empty() {
                    let new_selected = (selected + skills.len() - 1) % skills.len();
                    state.overlay = Overlay::SkillsPicker {
                        selected: new_selected,
                        skills,
                    };
                }
            }
            KeyCode::Down => {
                if !skills.is_empty() {
                    let new_selected = (selected + 1) % skills.len();
                    state.overlay = Overlay::SkillsPicker {
                        selected: new_selected,
                        skills,
                    };
                }
            }
            KeyCode::Enter => {
                let inserted = skills
                    .get(selected)
                    .map(|(name, source)| insert_skill(state, name, source))
                    .unwrap_or(false);
                if !inserted {
                    state.overlay = Overlay::SkillsPicker { selected, skills };
                }
            }
            _ => {
                state.overlay = Overlay::SkillsPicker { selected, skills };
            }
        },
        Overlay::MemoryPicker {
            mut selected,
            listing,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                let count = listing.row_count();
                if count > 0 {
                    selected = (selected + count - 1) % count;
                }
                state.overlay = Overlay::MemoryPicker { selected, listing };
            }
            KeyCode::Down => {
                let count = listing.row_count();
                if count > 0 {
                    selected = (selected + 1) % count;
                }
                state.overlay = Overlay::MemoryPicker { selected, listing };
            }
            KeyCode::Home => {
                state.overlay = Overlay::MemoryPicker {
                    selected: 0,
                    listing,
                };
            }
            KeyCode::End => {
                let selected = listing.row_count().saturating_sub(1);
                state.overlay = Overlay::MemoryPicker { selected, listing };
            }
            KeyCode::Left | KeyCode::Right => {
                let toggle = listing
                    .row(selected)
                    .map(|(_, row)| {
                        row.action == crate::memory_files::MemoryAction::ToggleAutoMemory
                    })
                    .unwrap_or(false);
                if toggle {
                    apply_memory_action(state, selected, *listing);
                } else {
                    state.overlay = Overlay::MemoryPicker { selected, listing };
                }
            }
            KeyCode::Enter => apply_memory_action(state, selected, *listing),
            _ => {
                state.overlay = Overlay::MemoryPicker { selected, listing };
            }
        },
        Overlay::GitPicker {
            mut selected,
            status,
            blocked,
        } => match key.code {
            KeyCode::Esc => {
                state.overlay = Overlay::None;
            }
            KeyCode::Up => {
                selected = (selected + 8) % 9;
                state.overlay = Overlay::GitPicker {
                    selected,
                    status,
                    blocked,
                };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 9;
                state.overlay = Overlay::GitPicker {
                    selected,
                    status,
                    blocked,
                };
            }
            KeyCode::Home => {
                state.overlay = Overlay::GitPicker {
                    selected: 0,
                    status,
                    blocked,
                };
            }
            KeyCode::End => {
                state.overlay = Overlay::GitPicker {
                    selected: 8,
                    status,
                    blocked,
                };
            }
            KeyCode::Enter => apply_git_picker(state, store, selected, *status),
            _ => {
                state.overlay = Overlay::GitPicker {
                    selected,
                    status,
                    blocked,
                };
            }
        },
        Overlay::GitStatus { status, mut scroll } => {
            let max = status.display_changes().len().saturating_sub(1);
            match key.code {
                KeyCode::Esc => state.overlay = Overlay::None,
                code => {
                    if let Some(next) = git_scroll_key(code, scroll, max) {
                        scroll = next;
                    }
                    state.overlay = Overlay::GitStatus { status, scroll };
                }
            }
        }
        Overlay::GitConfirm { plan, mut scroll } => {
            let max = plan.files.len().saturating_sub(1);
            match key.code {
                KeyCode::Esc => open_git_picker(state, store),
                KeyCode::Enter => commit_git_plan(state, store, *plan),
                code => {
                    if let Some(next) = git_scroll_key(code, scroll, max) {
                        scroll = next;
                    }
                    state.overlay = Overlay::GitConfirm { plan, scroll };
                }
            }
        }
        Overlay::GitPushPicker {
            mut selected,
            targets,
        } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Up => {
                let count = targets.len() + 1;
                selected = (selected + count - 1) % count;
                state.overlay = Overlay::GitPushPicker { selected, targets };
            }
            KeyCode::Down => {
                let count = targets.len() + 1;
                selected = (selected + 1) % count;
                state.overlay = Overlay::GitPushPicker { selected, targets };
            }
            KeyCode::Home => {
                state.overlay = Overlay::GitPushPicker {
                    selected: 0,
                    targets,
                };
            }
            KeyCode::End => {
                state.overlay = Overlay::GitPushPicker {
                    selected: targets.len(),
                    targets,
                };
            }
            KeyCode::Enter => apply_git_push_picker(state, store, selected, targets),
            _ => {
                state.overlay = Overlay::GitPushPicker { selected, targets };
            }
        },
        Overlay::GitPushConfirm { plan } => match key.code {
            KeyCode::Esc => open_git_push_picker(state, store),
            KeyCode::Enter => push_git_plan(state, store, *plan),
            _ => {
                state.overlay = Overlay::GitPushConfirm { plan };
            }
        },
        Overlay::GitChecks { report, mut scroll } => {
            let max = report.checks.len().saturating_sub(1);
            match key.code {
                KeyCode::Esc => state.overlay = Overlay::None,
                code => {
                    if let Some(next) = git_scroll_key(code, scroll, max) {
                        scroll = next;
                    }
                    state.overlay = Overlay::GitChecks { report, scroll };
                }
            }
        }
        Overlay::GitMergePicker { mut selected } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Up => {
                selected = (selected + 3) % 4;
                state.overlay = Overlay::GitMergePicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 4;
                state.overlay = Overlay::GitMergePicker { selected };
            }
            KeyCode::Enter => match selected {
                0..=2 => {
                    let method = match selected {
                        0 => crate::git_workflow::PrMergeMethod::Squash,
                        1 => crate::git_workflow::PrMergeMethod::Merge,
                        _ => crate::git_workflow::PrMergeMethod::Rebase,
                    };
                    open_git_merge_confirm(state, method);
                }
                _ => state.overlay = Overlay::None,
            },
            _ => {
                state.overlay = Overlay::GitMergePicker { selected };
            }
        },
        Overlay::GitMergeConfirm { plan } => match key.code {
            KeyCode::Esc => open_git_picker(state, store),
            KeyCode::Enter => create_git_merge(state, store, *plan),
            _ => {
                state.overlay = Overlay::GitMergeConfirm { plan };
            }
        },
        Overlay::GitReviewPicker { mut selected } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Up => {
                selected = (selected + 3) % 4;
                state.overlay = Overlay::GitReviewPicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 4;
                state.overlay = Overlay::GitReviewPicker { selected };
            }
            KeyCode::Enter => match selected {
                0..=2 => {
                    let action = match selected {
                        0 => crate::git_workflow::PrReviewAction::Approve,
                        1 => crate::git_workflow::PrReviewAction::RequestChanges,
                        _ => crate::git_workflow::PrReviewAction::Comment,
                    };
                    if action == crate::git_workflow::PrReviewAction::Approve {
                        open_git_review_confirm(state, action, None);
                    } else {
                        state.input = format!("/git review {} ", action.as_str());
                        state.overlay = Overlay::None;
                    }
                }
                _ => open_git_picker(state, store),
            },
            _ => {
                state.overlay = Overlay::GitReviewPicker { selected };
            }
        },
        Overlay::GitReviewConfirm { plan, mut scroll } => {
            let max = state.git_pr_scroll_max.get();
            scroll = scroll.min(max);
            match key.code {
                KeyCode::Esc => open_git_picker(state, store),
                KeyCode::Enter => create_git_review(state, store, *plan),
                code => {
                    if let Some(next) = git_scroll_key(code, scroll, max) {
                        scroll = next;
                    }
                    state.overlay = Overlay::GitReviewConfirm { plan, scroll };
                }
            }
        }
        Overlay::GitPrConfirm { plan, mut scroll } => {
            let max = state.git_pr_scroll_max.get();
            scroll = scroll.min(max);
            match key.code {
                KeyCode::Esc => open_git_picker(state, store),
                KeyCode::Enter => create_git_pr(state, store, *plan),
                code => {
                    if let Some(next) = git_scroll_key(code, scroll, max) {
                        scroll = next;
                    }
                    state.overlay = Overlay::GitPrConfirm { plan, scroll };
                }
            }
        }
        Overlay::ModePicker { mut selected } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + 3) % 4;
                state.overlay = Overlay::ModePicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 4;
                state.overlay = Overlay::ModePicker { selected };
            }
            KeyCode::Enter => {
                let modes = [
                    PermissionMode::Default,
                    PermissionMode::AcceptEdits,
                    PermissionMode::BypassPermissions,
                    PermissionMode::Plan,
                ];
                if let Some(mode) = modes.get(selected) {
                    state.apply_permission_mode(store, *mode);
                    state.notice = Some(format!("permission mode: {mode}"));
                }
            }
            _ => {
                state.overlay = Overlay::ModePicker { selected };
            }
        },
        Overlay::RolesPicker {
            mut selected,
            roles,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + roles.len() - 1) % roles.len();
                state.overlay = Overlay::RolesPicker { selected, roles };
            }
            KeyCode::Down => {
                selected = (selected + 1) % roles.len();
                state.overlay = Overlay::RolesPicker { selected, roles };
            }
            KeyCode::Enter => {
                if let Some(role) = roles.get(selected) {
                    let preview: String = role
                        .prompt
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(160)
                        .collect();
                    let preview = crate::sanitize::sanitize_terminal_text(&preview);
                    let prompt_path = role.prompt_path.display().to_string();
                    let prompt_path = crate::sanitize::sanitize_terminal_text(&prompt_path);
                    let config_path = role.config_path.display().to_string();
                    let config_path = crate::sanitize::sanitize_terminal_text(&config_path);
                    let effort = role
                        .effort
                        .as_deref()
                        .map(|effort| format!("@{effort}"))
                        .unwrap_or_default();
                    let hooks = if role.hook_events.is_empty() {
                        "none".to_string()
                    } else {
                        role.hook_events.join(", ")
                    };
                    state.notice = Some(format!(
                        "{} · {}/{}{effort}\nhooks: {hooks}\nconfig: {} ({})\nprompt: {} ({})\n{preview}",
                        role.id.as_str(),
                        role.provider,
                        role.model,
                        config_path,
                        role.config_source.as_str(),
                        prompt_path,
                        role.prompt_source.as_str(),
                    ));
                }
                state.overlay = Overlay::RolesPicker { selected, roles };
            }
            _ => {
                state.overlay = Overlay::RolesPicker { selected, roles };
            }
        },
        Overlay::AuthPicker { mut selected } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + PROVIDERS.len() * 2 - 1) % (PROVIDERS.len() * 2);
                state.overlay = Overlay::AuthPicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % (PROVIDERS.len() * 2);
                state.overlay = Overlay::AuthPicker { selected };
            }
            KeyCode::Enter => {
                let applied = auth_choices()
                    .nth(selected)
                    .map(|(provider, mode)| apply_auth_mode(state, provider, mode))
                    .unwrap_or(false);
                if !applied {
                    state.overlay = Overlay::AuthPicker { selected };
                }
            }
            _ => {
                state.overlay = Overlay::AuthPicker { selected };
            }
        },
        Overlay::AuthProviderPicker {
            provider,
            mut selected,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up | KeyCode::Down => {
                selected = (selected + 1) % 2;
                state.overlay = Overlay::AuthProviderPicker { provider, selected };
            }
            KeyCode::Enter => {
                let mode = if selected == 1 {
                    crate::config::AuthMode::Api
                } else {
                    crate::config::AuthMode::Subscription
                };
                if !apply_auth_mode(state, provider, mode) {
                    state.overlay = Overlay::AuthProviderPicker { provider, selected };
                }
            }
            _ => {
                state.overlay = Overlay::AuthProviderPicker { provider, selected };
            }
        },
        Overlay::OrchestratePicker { mut selected } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + 3) % 4;
                state.overlay = Overlay::OrchestratePicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 4;
                state.overlay = Overlay::OrchestratePicker { selected };
            }
            KeyCode::Enter => match selected {
                0 => {
                    state.set_session_mode(store, SessionMode::Orchestrate);
                    state.notice = Some("orchestrate mode: prompts spawn worker harnesses".into());
                }
                1 => {
                    state.set_session_mode(store, SessionMode::Single);
                    state.notice =
                        Some("single harness mode: prompts run on the current provider".into());
                }
                2 => {
                    state.input = "/orchestrate --plan-only ".to_string();
                    state.overlay = Overlay::None;
                }
                _ => open_runs_picker(state, store, false),
            },
            _ => {
                state.overlay = Overlay::OrchestratePicker { selected };
            }
        },
        Overlay::GoalPicker { mut selected } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                selected = (selected + 3) % 4;
                state.overlay = Overlay::GoalPicker { selected };
            }
            KeyCode::Down => {
                selected = (selected + 1) % 4;
                state.overlay = Overlay::GoalPicker { selected };
            }
            KeyCode::Enter => match selected {
                0 => {
                    state.input = "/goal ".to_string();
                    state.overlay = Overlay::None;
                }
                1 => match state.goal.clone() {
                    Some(goal) => {
                        state.set_goal_state(store, Some(goal), true);
                        state.notice = Some("goal paused (not injected into new turns)".into());
                    }
                    None => {
                        state.notice =
                            Some("no goal to pause; set one with /goal <criteria>".into())
                    }
                },
                2 => match state.goal.clone() {
                    Some(goal) => {
                        state.set_goal_state(store, Some(goal), false);
                        state.notice = Some("goal resumed".into());
                    }
                    None => {
                        state.notice =
                            Some("no goal to resume; set one with /goal <criteria>".into())
                    }
                },
                _ => {
                    state.set_goal_state(store, None, false);
                    state.notice = Some("goal cleared".into());
                }
            },
            _ => {
                state.overlay = Overlay::GoalPicker { selected };
            }
        },
        Overlay::QueuePicker {
            mut selected,
            clear_armed,
        } => {
            let count = state.queued_messages.len();
            if count == 0 {
                state.overlay = Overlay::None;
                state.notice = Some("queue: empty".into());
                return;
            }
            match key.code {
                KeyCode::Esc => {}
                KeyCode::Up if key.modifiers == KeyModifiers::CONTROL => {
                    if selected > 0 {
                        let mut messages = state.queued_messages.clone();
                        messages.swap(selected, selected - 1);
                        match store
                            .lock()
                            .unwrap()
                            .replace_queued_messages(&state.thread.id, &messages)
                        {
                            Ok(()) => {
                                state.queued_messages = messages;
                                selected -= 1;
                                state.notice =
                                    Some(format!("moved queued item {} up", selected + 2));
                            }
                            Err(error) => {
                                state.notice = Some(format!("cannot reorder the queue: {error}"))
                            }
                        }
                    }
                    state.overlay = Overlay::QueuePicker {
                        selected,
                        clear_armed: false,
                    };
                }
                KeyCode::Down if key.modifiers == KeyModifiers::CONTROL => {
                    if selected + 1 < count {
                        let mut messages = state.queued_messages.clone();
                        messages.swap(selected, selected + 1);
                        match store
                            .lock()
                            .unwrap()
                            .replace_queued_messages(&state.thread.id, &messages)
                        {
                            Ok(()) => {
                                state.queued_messages = messages;
                                selected += 1;
                                state.notice = Some(format!("moved queued item {} down", selected));
                            }
                            Err(error) => {
                                state.notice = Some(format!("cannot reorder the queue: {error}"))
                            }
                        }
                    }
                    state.overlay = Overlay::QueuePicker {
                        selected,
                        clear_armed: false,
                    };
                }
                KeyCode::Up => {
                    selected = (selected + count - 1) % count;
                    state.overlay = Overlay::QueuePicker {
                        selected,
                        clear_armed: false,
                    };
                }
                KeyCode::Down => {
                    selected = (selected + 1) % count;
                    state.overlay = Overlay::QueuePicker {
                        selected,
                        clear_armed: false,
                    };
                }
                KeyCode::Enter => {
                    if send_queued_item(state, store, engine_command_sender, selected) {
                        state.overlay = Overlay::None;
                    } else if !state.queued_messages.is_empty() {
                        selected = selected.min(state.queued_messages.len() - 1);
                        state.overlay = Overlay::QueuePicker {
                            selected,
                            clear_armed: false,
                        };
                    }
                }
                KeyCode::Char('e') => {
                    state.input = format!("/queue edit {} ", selected + 1);
                    state.overlay = Overlay::None;
                }
                KeyCode::Char('d') => {
                    let mut messages = state.queued_messages.clone();
                    messages.remove(selected);
                    match store
                        .lock()
                        .unwrap()
                        .replace_queued_messages(&state.thread.id, &messages)
                    {
                        Ok(()) => {
                            state.queued_messages = messages;
                            let deleted = selected + 1;
                            if state.queued_messages.is_empty() {
                                state.overlay = Overlay::None;
                                state.notice =
                                    Some(format!("deleted queued item {deleted}; queue: empty"));
                            } else {
                                selected = selected.min(state.queued_messages.len() - 1);
                                state.overlay = Overlay::QueuePicker {
                                    selected,
                                    clear_armed: false,
                                };
                                state.notice = Some(format!("deleted queued item {deleted}"));
                            }
                        }
                        Err(error) => {
                            state.notice = Some(format!("cannot delete from the queue: {error}"))
                        }
                    }
                }
                KeyCode::Char('c') => {
                    if !clear_armed {
                        state.overlay = Overlay::QueuePicker {
                            selected,
                            clear_armed: true,
                        };
                        state.notice =
                            Some(format!("press c again to clear {count} queued message(s)"));
                    } else {
                        state.queued_messages.clear();
                        match store
                            .lock()
                            .unwrap()
                            .clear_queued_messages(&state.thread.id)
                        {
                            Ok(()) => {
                                state.overlay = Overlay::None;
                                state.notice = Some("queue cleared".into());
                            }
                            Err(error) => {
                                state.notice = Some(format!("cannot clear queue: {error}"));
                                state.overlay = Overlay::QueuePicker {
                                    selected,
                                    clear_armed: false,
                                };
                            }
                        }
                    }
                }
                _ => {
                    state.overlay = Overlay::QueuePicker {
                        selected,
                        clear_armed: false,
                    };
                }
            }
        }
        Overlay::ThreadPicker {
            selected,
            threads,
            action,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up
                if action == ThreadPickerAction::Pin && key.modifiers == KeyModifiers::CONTROL =>
            {
                reorder_selected_pin(state, store, selected, threads, true);
            }
            KeyCode::Down
                if action == ThreadPickerAction::Pin && key.modifiers == KeyModifiers::CONTROL =>
            {
                reorder_selected_pin(state, store, selected, threads, false);
            }
            KeyCode::Up | KeyCode::Down
                if action == ThreadPickerAction::Pin && !key.modifiers.is_empty() =>
            {
                state.overlay = Overlay::ThreadPicker {
                    selected,
                    threads,
                    action,
                };
            }
            KeyCode::Up => {
                if !threads.is_empty() {
                    let new_selected = (selected + threads.len() - 1) % threads.len();
                    state.overlay = Overlay::ThreadPicker {
                        selected: new_selected,
                        threads,
                        action,
                    };
                }
            }
            KeyCode::Down => {
                if !threads.is_empty() {
                    let new_selected = (selected + 1) % threads.len();
                    state.overlay = Overlay::ThreadPicker {
                        selected: new_selected,
                        threads,
                        action,
                    };
                }
            }
            KeyCode::Enter => {
                let choice_id = threads.get(selected).map(|choice| choice.full_id.clone());
                if let Some(id) = choice_id {
                    if action == ThreadPickerAction::Pin {
                        if toggle_thread_pin_by_id(state, store, &id).is_some() {
                            let threads = project_thread_choices(state, store);
                            let selected = threads
                                .iter()
                                .position(|choice| choice.full_id == id)
                                .unwrap_or(0);
                            state.overlay = Overlay::ThreadPicker {
                                selected,
                                threads,
                                action,
                            };
                        }
                    } else {
                        open_thread_by_id(state, store, &id);
                    }
                }
            }
            _ => {
                state.overlay = Overlay::ThreadPicker {
                    selected,
                    threads,
                    action,
                };
            }
        },
        Overlay::InboxPicker { selected, items } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                if !items.is_empty() {
                    let new_selected = (selected + items.len() - 1) % items.len();
                    state.overlay = Overlay::InboxPicker {
                        selected: new_selected,
                        items,
                    };
                }
            }
            KeyCode::Down => {
                if !items.is_empty() {
                    let new_selected = (selected + 1) % items.len();
                    state.overlay = Overlay::InboxPicker {
                        selected: new_selected,
                        items,
                    };
                }
            }
            KeyCode::Enter => {
                if let Some(item) = items.get(selected) {
                    open_thread_by_id(state, store, &item.thread_id);
                }
            }
            _ => {
                state.overlay = Overlay::InboxPicker { selected, items };
            }
        },
        Overlay::GrepPicker {
            mut selected,
            mut query,
            matches,
            mut filtered,
            base_query,
            case_sensitive,
            word,
            regex,
            truncated,
            loading,
            request,
        } => {
            match key.code {
                KeyCode::Esc => {
                    if loading || query.is_empty() {
                        return;
                    }
                    query.clear();
                    selected = 0;
                    filtered = grep_filter_indices(&matches, &query);
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                    filtered = grep_filter_indices(&matches, &query);
                }
                KeyCode::Char(character)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    query.push(character);
                    selected = 0;
                    filtered = grep_filter_indices(&matches, &query);
                }
                KeyCode::Up => {
                    if !filtered.is_empty() {
                        selected = (selected + filtered.len() - 1) % filtered.len();
                    }
                }
                KeyCode::Down => {
                    if !filtered.is_empty() {
                        selected = (selected + 1) % filtered.len();
                    }
                }
                KeyCode::PageUp => selected = selected.saturating_sub(10),
                KeyCode::PageDown => {
                    if !filtered.is_empty() {
                        selected = (selected + 10).min(filtered.len() - 1);
                    }
                }
                KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if loading {
                        state.notice =
                            Some("grep: wait for the search to finish, then ctrl+o".into());
                    } else if let Some(found) = filtered
                        .get(selected)
                        .and_then(|index| matches.get(*index))
                        .cloned()
                    {
                        if launch_picker_editor(
                            state,
                            store,
                            "grep",
                            &found.path,
                            Some(found.line),
                        ) {
                            return;
                        }
                    } else {
                        state.notice = Some("grep: no matches".into());
                    }
                }
                KeyCode::Enter => {
                    if let Some(index) = filtered.get(selected) {
                        if let Some(found) = matches.get(*index) {
                            let project = crate::files::recent_project_key(&state.thread.cwd);
                            let _ = store
                                .lock()
                                .unwrap()
                                .record_recent_file(&project, &found.path);
                            let target = crate::sanitize::sanitize_terminal_text(&format!(
                                "{}:{}",
                                found.path, found.line
                            ))
                            .into_owned();
                            state.insert_input_str(&format!("{target} "));
                            state.notice = Some(format!("inserted {target}"));
                            return;
                        }
                    } else if !loading {
                        state.notice = Some("grep: no matches".into());
                    }
                }
                _ => {}
            }
            state.overlay = Overlay::GrepPicker {
                selected,
                query,
                matches,
                filtered,
                base_query,
                case_sensitive,
                word,
                regex,
                truncated,
                loading,
                request,
            };
        }
        Overlay::FilesPicker {
            mut selected,
            mut query,
            entries,
            mut filtered,
            base_query,
            mut line,
            command_line,
            recent,
            truncated,
            loading,
            request,
        } => {
            match key.code {
                KeyCode::Esc => {
                    if loading || query.is_empty() {
                        return;
                    }
                    query.clear();
                    selected = 0;
                    line = command_line;
                    filtered = files_filter_indices(&entries, &query, &recent);
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                    let (filter, typed_line) = split_line_target(&query);
                    line = typed_line.or(command_line);
                    filtered = files_filter_indices(&entries, &filter, &recent);
                }
                KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if loading {
                        state.notice =
                            Some("files: wait for the scan to finish, then ctrl+o".into());
                    } else if let Some(path) = filtered
                        .get(selected)
                        .and_then(|index| entries.get(*index))
                        .cloned()
                    {
                        if launch_picker_editor(state, store, "files", &path, line) {
                            return;
                        }
                    } else {
                        state.notice = Some("files: no matches".into());
                    }
                }
                KeyCode::Char(character)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    query.push(character);
                    selected = 0;
                    let (filter, typed_line) = split_line_target(&query);
                    line = typed_line.or(command_line);
                    filtered = files_filter_indices(&entries, &filter, &recent);
                }
                KeyCode::Up => {
                    if !filtered.is_empty() {
                        selected = (selected + filtered.len() - 1) % filtered.len();
                    }
                }
                KeyCode::Down => {
                    if !filtered.is_empty() {
                        selected = (selected + 1) % filtered.len();
                    }
                }
                KeyCode::PageUp => selected = selected.saturating_sub(10),
                KeyCode::PageDown => {
                    if !filtered.is_empty() {
                        selected = (selected + 10).min(filtered.len() - 1);
                    }
                }
                KeyCode::Enter => {
                    if let Some(index) = filtered.get(selected) {
                        if let Some(path) = entries.get(*index).cloned() {
                            let project = crate::files::recent_project_key(&state.thread.cwd);
                            let _ = store.lock().unwrap().record_recent_file(&project, &path);
                            let target = match line {
                                Some(line) => format!("{path}:{line}"),
                                None => path.clone(),
                            };
                            let target =
                                crate::sanitize::sanitize_terminal_text(&target).into_owned();
                            state.insert_input_str(&format!("{target} "));
                            state.notice = Some(format!("inserted {target}"));
                            return;
                        }
                    } else if !loading {
                        state.notice = Some("files: no matches".into());
                    }
                }
                _ => {}
            }
            state.overlay = Overlay::FilesPicker {
                selected,
                query,
                entries,
                filtered,
                base_query,
                line,
                command_line,
                recent,
                truncated,
                loading,
                request,
            };
        }
        Overlay::IssuePicker {
            mut selected,
            issues,
            root,
            repo,
            loading,
            error,
        } => {
            let mut keep = true;
            match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Up if !issues.is_empty() => {
                    selected = (selected + issues.len() - 1) % issues.len();
                }
                KeyCode::Down if !issues.is_empty() => {
                    selected = (selected + 1) % issues.len();
                }
                KeyCode::Enter if !loading && error.is_none() && !issues.is_empty() => {
                    keep = false;
                    if let (Some(root), Some(issue)) = (root.clone(), issues.get(selected).cloned())
                    {
                        begin_issue_task(
                            state,
                            store,
                            crate::tasks::TaskPlan {
                                root,
                                repo: repo.clone(),
                                issue,
                            },
                        );
                    }
                }
                _ => {}
            }
            if keep {
                state.overlay = Overlay::IssuePicker {
                    selected,
                    issues,
                    root,
                    repo,
                    loading,
                    error,
                };
            }
        }
        Overlay::CheckpointPicker {
            selected,
            checkpoints,
        } => match key.code {
            KeyCode::Esc => {}
            KeyCode::Up => {
                if !checkpoints.is_empty() {
                    let new_selected = (selected + checkpoints.len() - 1) % checkpoints.len();
                    state.overlay = Overlay::CheckpointPicker {
                        selected: new_selected,
                        checkpoints,
                    };
                }
            }
            KeyCode::Down => {
                if !checkpoints.is_empty() {
                    let new_selected = (selected + 1) % checkpoints.len();
                    state.overlay = Overlay::CheckpointPicker {
                        selected: new_selected,
                        checkpoints,
                    };
                }
            }
            KeyCode::Enter => {
                if let Some((turn, _)) = checkpoints.get(selected) {
                    let cwd = std::path::PathBuf::from(&state.thread.cwd);
                    let result = {
                        let guard = store.lock().unwrap();
                        guard
                            .get_checkpoint(&state.thread.id, *turn)
                            .unwrap_or(None)
                    };
                    if let Some(checkpoint) = result {
                        match crate::checkpoints::diff_checkpoint_against_worktree(
                            &cwd,
                            &checkpoint.git_ref,
                        ) {
                            Ok(diff) => {
                                let lines: Vec<&str> = diff.lines().take(200).collect();
                                let mut text = lines.join("\n");
                                if diff.lines().count() > 200 {
                                    text.push_str("\n[...truncated]");
                                }
                                state.diff_output = Some(text);
                            }
                            Err(error) => state.notice = Some(format!("diff failed: {error}")),
                        }
                    }
                }
            }
            _ => {
                state.overlay = Overlay::CheckpointPicker {
                    selected,
                    checkpoints,
                };
            }
        },
        Overlay::CodeConfirm { turn, git_ref } => match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                let cwd = std::path::PathBuf::from(&state.thread.cwd);
                match restore_checkpoint(&cwd, &git_ref) {
                    Ok(()) => state.notice = Some(format!("restored code to turn {}", turn - 1)),
                    Err(error) => state.notice = Some(format!("restore failed: {error}")),
                }
            }
            _ => {}
        },
        Overlay::HandoffPreview { pending } => match key.code {
            KeyCode::Enter => {
                state.overlay = Overlay::None;
                dispatch_submit(
                    state,
                    store,
                    engine_command_sender,
                    pending.prompt.clone(),
                    false,
                    None,
                    false,
                );
            }
            KeyCode::Char('n') | KeyCode::Char('N') => {
                state.overlay = Overlay::None;
                state.notice = Some("sending without a handoff".into());
                dispatch_submit(
                    state,
                    store,
                    engine_command_sender,
                    pending.prompt.clone(),
                    true,
                    None,
                    false,
                );
            }
            KeyCode::Esc => {
                state.overlay = Overlay::None;
                state.set_input(pending.prompt.clone());
                state.notice = Some("handoff cancelled; the prompt is back in the composer".into());
            }
            _ => {
                state.overlay = Overlay::HandoffPreview { pending };
            }
        },
        Overlay::OrchestrationPreview { preview } => match key.code {
            KeyCode::Esc => {
                state.set_input(preview.goal.clone());
                state.notice = Some("plan cancelled and returned to the composer".into());
            }
            KeyCode::Enter | KeyCode::Char('r') | KeyCode::Char('R') => {
                start_previewed_orchestration(state, *preview);
            }
            _ => {
                state.overlay = Overlay::OrchestrationPreview { preview };
            }
        },
        Overlay::DirtyConfirm {
            goal,
            max_tasks,
            plan_file,
        } => match key.code {
            KeyCode::Enter => start_orchestration(state, goal, max_tasks, plan_file, None),
            KeyCode::Char('s') | KeyCode::Char('S') => {
                if goal.trim().is_empty() {
                    state.overlay = Overlay::DirtyConfirm {
                        goal,
                        max_tasks,
                        plan_file,
                    };
                    state.notice = Some(
                        "a single harness needs a prompt; esc returns it to the composer".into(),
                    );
                } else {
                    submit(state, store, engine_command_sender, goal);
                }
            }
            KeyCode::Esc => {
                state.set_input(goal);
                state.notice = Some(
                    "orchestration cancelled; commit or stash, or run a single harness".into(),
                );
            }
            _ => {
                state.overlay = Overlay::DirtyConfirm {
                    goal,
                    max_tasks,
                    plan_file,
                };
            }
        },
        Overlay::None => {
            handle_composer_key(state, store, engine_command_sender, key);
        }
    }
}

fn start_native_rewind(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    turn: i64,
    text: String,
) {
    if state.native_rewind_running {
        state.notice = Some("a native rewind is already running".into());
        return;
    }
    if state.running {
        state.notice = Some("interrupt the current turn before a native rewind".into());
        return;
    }
    if !matches!(
        state.thread.current_provider,
        ProviderId::Codex | ProviderId::OpenCode
    ) {
        state.notice =
            Some("native rewind is Codex and OpenCode-only; use /rewind without --native".into());
        return;
    }
    let persisted = {
        let guard = store.lock().unwrap();
        ensure_persisted(&guard, &mut state.thread)
    };
    if let Err(error) = persisted {
        state.notice = Some(format!("cannot prepare native rewind: {error}"));
        return;
    }
    state.native_rewind_running = true;
    state.notice = Some(format!(
        "rewinding {} session natively...",
        state.thread.current_provider
    ));
    let home = state.home.clone();
    let source = state.thread.clone();
    let sender = state.native_rewind_sender.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<bool> {
            let store = BatonStore::open(&home.join("baton.sqlite"))?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let recorder_store =
                Arc::new(Mutex::new(BatonStore::open(&home.join("baton.sqlite"))?));
            let recorder = crate::process::ProcessRecorder::new(recorder_store, source.cwd.clone());
            let outcome = runtime.block_on(crate::provider_runtime::rewind_to_turn(
                &store, &home, &source, turn, recorder,
            ))?;
            Ok(outcome.provider_retry_skipped)
        })();
        let event = match result {
            Ok(provider_retry_skipped) => NativeRewindEvent::Done {
                turn,
                text,
                provider_retry_skipped,
            },
            Err(error) => NativeRewindEvent::Failed(error.to_string()),
        };
        let _ = sender.send(event);
    });
}

fn apply_grep_picker_event(state: &mut TuiState, event: GrepPickerEvent) {
    let GrepPickerEvent::Loaded {
        request,
        base_query,
        case_sensitive,
        word,
        regex,
        result,
    } = event;
    let query = match &state.overlay {
        Overlay::GrepPicker {
            request: current,
            query,
            ..
        } if *current == request => query.clone(),
        _ => return,
    };
    match result {
        Ok(listing) if listing.matches.is_empty() => {
            state.overlay = Overlay::None;
            state.notice = Some(
                crate::sanitize::sanitize_terminal_text(&format!(
                    "grep: no matches for \"{base_query}\""
                ))
                .into_owned(),
            );
        }
        Ok(listing) => {
            let filtered = grep_filter_indices(&listing.matches, &query);
            state.overlay = Overlay::GrepPicker {
                selected: 0,
                query,
                matches: listing.matches,
                filtered,
                base_query,
                case_sensitive,
                word,
                regex,
                truncated: listing.truncated,
                loading: false,
                request,
            };
        }
        Err(error) => {
            state.overlay = Overlay::None;
            state.notice = Some(
                crate::sanitize::sanitize_terminal_text(&format!("grep: {error}")).into_owned(),
            );
        }
    }
}

fn apply_files_picker_event(state: &mut TuiState, event: FilesPickerEvent) {
    let FilesPickerEvent::Loaded {
        request,
        base_query,
        result,
    } = event;
    let (query, command_line, recent) = match &state.overlay {
        Overlay::FilesPicker {
            request: current,
            query,
            command_line,
            recent,
            ..
        } if *current == request => (query.clone(), *command_line, recent.clone()),
        _ => return,
    };
    let (filter, typed_line) = split_line_target(&query);
    let line = typed_line.or(command_line);
    match result {
        Ok(listing) if listing.files.is_empty() => {
            state.overlay = Overlay::None;
            let line_note = line
                .map(|line| format!(" (line {line})"))
                .unwrap_or_default();
            let surface = if state.files_picker_include_ignored {
                "files --ignored"
            } else {
                "files"
            };
            let notice = if base_query.is_empty() {
                if state.files_picker_include_ignored {
                    format!("{surface}: no files here · cache directories are still pruned")
                } else {
                    format!("{surface}: no files here · caches and build output are pruned")
                }
            } else {
                format!("{surface}: no matches for \"{base_query}\"{line_note}")
            };
            state.notice = Some(crate::sanitize::sanitize_terminal_text(&notice).into_owned());
        }
        Ok(listing) => {
            let filtered = files_filter_indices(&listing.files, &filter, &recent);
            state.overlay = Overlay::FilesPicker {
                selected: 0,
                query,
                entries: listing.files,
                filtered,
                base_query,
                line,
                command_line,
                recent,
                truncated: listing.truncated,
                loading: false,
                request,
            };
        }
        Err(error) => {
            state.overlay = Overlay::None;
            state.notice = Some(
                crate::sanitize::sanitize_terminal_text(&format!("files: {error}")).into_owned(),
            );
        }
    }
}

fn open_issue_picker(state: &mut TuiState) {
    if state.running {
        state.notice = Some("wait for the current turn to finish before starting a task".into());
        return;
    }
    state.issue_request += 1;
    let request = state.issue_request;
    state.overlay = Overlay::IssuePicker {
        selected: 0,
        issues: Vec::new(),
        root: None,
        repo: String::new(),
        loading: true,
        error: None,
    };
    let cwd = state.thread.cwd.clone();
    let sender = state.issue_picker_sender.clone();
    std::thread::spawn(move || {
        let result = crate::tasks::list_open_issues(std::path::Path::new(&cwd), 30)
            .map_err(|error| error.to_string());
        let _ = sender.send(IssuePickerEvent::Loaded { request, result });
    });
}

fn apply_issue_picker_event(state: &mut TuiState, event: IssuePickerEvent) {
    let IssuePickerEvent::Loaded { request, result } = event;
    if request != state.issue_request {
        return;
    }
    let selected = match &state.overlay {
        Overlay::IssuePicker { selected, .. } => *selected,
        _ => return,
    };
    state.overlay = match result {
        Ok(list) => {
            let issues = list.issues;
            Overlay::IssuePicker {
                selected: selected.min(issues.len().saturating_sub(1)),
                issues,
                root: Some(list.root),
                repo: list.repo,
                loading: false,
                error: None,
            }
        }
        Err(error) => Overlay::IssuePicker {
            selected,
            issues: Vec::new(),
            root: None,
            repo: String::new(),
            loading: false,
            error: Some(crate::sanitize::sanitize_terminal_text(&error).into_owned()),
        },
    };
}

fn start_issue_task(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, number: u64) {
    start_issue_task_with(state, store, number, &crate::git_workflow::gh_binary());
}

fn start_issue_task_with(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    number: u64,
    gh: &std::path::Path,
) {
    if state.running {
        state.notice = Some("wait for the current turn to finish before starting a task".into());
        return;
    }
    let plan =
        match crate::tasks::plan_task_with(std::path::Path::new(&state.thread.cwd), number, gh) {
            Ok(plan) => plan,
            Err(error) => {
                state.notice = Some(
                    crate::sanitize::sanitize_terminal_text(&format!("task: {error}")).into_owned(),
                );
                return;
            }
        };
    begin_issue_task(state, store, plan);
}

fn begin_issue_task(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    plan: crate::tasks::TaskPlan,
) {
    if state.running {
        state.notice = Some("wait for the current turn to finish before starting a task".into());
        return;
    }
    let worktree = match crate::tasks::create_worktree(&state.home, &plan) {
        Ok(worktree) => worktree,
        Err(error) => {
            state.notice = Some(format!("cannot create task worktree: {error}"));
            return;
        }
    };
    let title = format!("#{} {}", plan.issue.number, plan.issue.title);
    state.thread = {
        let guard = store.lock().unwrap();
        guard.draft_thread(NewThread {
            title,
            cwd: worktree.path.to_string_lossy().to_string(),
            current_provider: state.thread.current_provider,
            current_model: None,
        })
    };
    state.thread.session_mode = SessionMode::Single;
    state.thread.permission_mode = state.permission_mode;
    state.history.clear();
    state.queued_messages.clear();
    state.thread.reasoning_effort = None;
    state.goal = None;
    state.goal_paused = false;
    state.thread.goal = None;
    state.thread.goal_paused = false;
    state.branch_label = None;
    state.diff_output = None;
    state.scroll_offset = 0;
    state.overlay = Overlay::None;
    state.banner_cache.borrow_mut().take();
    state.set_input(plan.issue.prompt());
    state.notice = Some(format!(
        "task #{} ready in {} · review the prompt, then press enter",
        plan.issue.number,
        worktree.path.display()
    ));
}

fn apply_native_rewind_event(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    event: NativeRewindEvent,
) {
    match event {
        NativeRewindEvent::Done {
            turn,
            text,
            provider_retry_skipped,
        } => {
            state.native_rewind_running = false;
            let checkpoint = {
                let guard = store.lock().unwrap();
                state.history = guard.list_messages(&state.thread.id).unwrap_or_default();
                state.queued_messages = guard
                    .list_queued_messages(&state.thread.id)
                    .unwrap_or_default();
                guard
                    .get_checkpoint(&state.thread.id, turn - 1)
                    .unwrap_or(None)
            };
            state.scroll_offset = 0;
            state.set_input(text);
            state.overlay = match checkpoint {
                Some(checkpoint) => Overlay::CodeConfirm {
                    turn,
                    git_ref: checkpoint.git_ref,
                },
                None => Overlay::None,
            };
            state.notice = Some(format!(
                "rewound to before turn {turn} natively{}{}",
                if provider_retry_skipped {
                    " (completed pending store rewind)"
                } else {
                    ""
                },
                if state.overlay_is_code_confirm() {
                    "; choose whether to restore code"
                } else {
                    ""
                }
            ));
        }
        NativeRewindEvent::Failed(error) => {
            state.native_rewind_running = false;
            state.notice = Some(format!("native rewind failed: {error}"));
        }
    }
}

fn apply_rewind(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, turn: i64, text: String) {
    let result = {
        let guard = store.lock().unwrap();
        guard.rewind_thread(&state.thread.id, turn)
    };
    match result {
        Ok(()) => {
            {
                let guard = store.lock().unwrap();
                state.history = guard.list_messages(&state.thread.id).unwrap_or_default();
                if let Some(checkpoint) = guard
                    .get_checkpoint(&state.thread.id, turn - 1)
                    .unwrap_or(None)
                {
                    state.overlay = Overlay::CodeConfirm {
                        turn,
                        git_ref: checkpoint.git_ref,
                    };
                }
            }
            state.scroll_offset = 0;
            state.queued_messages.clear();
            state.set_input(text);
            state.notice = Some(format!(
                "rewound to before turn {turn}; message restored to composer"
            ));
        }
        Err(error) => {
            state.notice = Some(format!("rewind failed: {error}"));
        }
    }
}

fn enqueue_message(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, text: String) {
    let _ = store
        .lock()
        .unwrap()
        .enqueue_message(&state.thread.id, &text);
    state.queued_messages.push(text);
}

/// Records a prompt the user typed, whichever path consumes it. A steered or
/// queued message must be recallable too, and the consecutive duplicate rule
/// matches the store so a later drain does not add it twice.
fn remember_prompt(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, text: &str) {
    if state.prompt_history.last().map(String::as_str) != Some(text) {
        state.prompt_history.push(text.to_string());
    }
    state.prompt_history_index = None;
    let recorded = {
        let guard = store.lock().unwrap();
        guard.record_prompt(&state.thread.cwd, text)
    };
    if let Err(error) = recorded {
        state.notice = Some(format!("cannot record prompt: {error}"));
    }
}

fn effective_permission_mode(
    selected: PermissionMode,
    provider_default: PermissionMode,
) -> PermissionMode {
    if selected == PermissionMode::Default {
        provider_default
    } else {
        selected
    }
}

fn send_queued_item(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    index: usize,
) -> bool {
    let taken = store
        .lock()
        .unwrap()
        .take_queued_message(&state.thread.id, index);
    match taken {
        Ok(Some(text)) => {
            state.queued_messages.remove(index);
            state.notice = Some(format!("sent queued item {}", index + 1));
            dispatch_message(state, store, engine_command_sender, text, false);
            true
        }
        Ok(None) => false,
        Err(error) => {
            state.notice = Some(format!("cannot send from queue: {error}"));
            false
        }
    }
}

fn dispatch_message(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    text: String,
    allow_commands: bool,
) {
    if allow_commands && text.starts_with('/') {
        handle_command(state, store, engine_command_sender, &text);
    } else if state.thread.session_mode == SessionMode::Orchestrate {
        if state.running {
            // Orchestrate is the default mode for new threads, so a message
            // typed during a live turn must steer that turn instead of being
            // dropped. A running orchestration is not a single turn; its
            // messages are queued below.
            remember_prompt(state, store, &text);
            let _ = engine_command_sender.send(EngineCommand::Steer {
                thread_id: state.thread.id.clone(),
                text,
            });
            state.notice = Some("steering the current turn...".into());
            return;
        }
        if state.orchestration_pending {
            remember_prompt(state, store, &text);
            enqueue_message(state, store, text);
            state.notice = Some(format!(
                "queued; press enter after the orchestration finishes ({} waiting)",
                state.queued_messages.len()
            ));
            return;
        }
        if orchestrate::is_conversational_greeting(&text) {
            submit(state, store, engine_command_sender, text);
            return;
        }
        if crate::worktree::repo_root(std::path::Path::new(&state.thread.cwd)).is_err() {
            state.notice = Some(
                "orchestrate needs a git repository; this prompt runs on a single harness".into(),
            );
            submit(state, store, engine_command_sender, text);
            return;
        }
        remember_prompt(state, store, &text);
        let text = if let Some(goal) = &state.goal {
            if state.goal_paused {
                text
            } else {
                format!("[goal: {goal}]\n{text}")
            }
        } else {
            text
        };
        request_orchestration(state, text, 4, None);
    } else if state.running {
        remember_prompt(state, store, &text);
        let _ = engine_command_sender.send(EngineCommand::Steer {
            thread_id: state.thread.id.clone(),
            text,
        });
        state.notice = Some("steering the current turn...".into());
    } else {
        submit(state, store, engine_command_sender, text);
    }
}

fn parse_queue_index(raw: Option<&String>, len: usize) -> Option<usize> {
    let index: usize = raw?.parse().ok()?;
    if index == 0 || index > len {
        return None;
    }
    Some(index - 1)
}

fn escape_review_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn format_review_notes(turn: i64, notes: &[ReviewNote]) -> String {
    let mut text = format!("Review the following line-anchored notes from turn {turn}:\n\n");
    for note in notes {
        text.push_str(&format!(
            "File: {}\nLine: {}\nChange: {}\nUser comment: \"{}\"\n\n",
            note.path,
            note.line,
            if note.added { "added" } else { "removed" },
            escape_review_text(&note.body)
        ));
    }
    text.trim_end().to_string()
}

fn previous_file_row(rows: &[diff_render::DiffRowRef], selected: usize) -> Option<usize> {
    let current_path = rows.get(selected)?.path.as_str();
    let change = rows[..selected]
        .iter()
        .rposition(|row| row.path != current_path)?;
    let path = rows[change].path.as_str();
    let mut start = change;
    while start > 0 && rows[start - 1].path == path {
        start -= 1;
    }
    Some(start)
}

fn next_file_row(rows: &[diff_render::DiffRowRef], selected: usize) -> Option<usize> {
    let current_path = rows.get(selected)?.path.as_str();
    rows.iter()
        .enumerate()
        .skip(selected + 1)
        .find(|(_, row)| row.path != current_path)
        .map(|(index, _)| index)
}

fn handle_activity_key(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    key: KeyEvent,
) {
    let Some(mut view) = state.activity.take() else {
        return;
    };
    let len = view.rows.len();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return,
        KeyCode::Up | KeyCode::Char('k') => {
            view.selected = view.selected.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if len > 0 {
                view.selected = (view.selected + 1).min(len - 1);
            }
        }
        KeyCode::Enter => view.expanded = !view.expanded,
        KeyCode::Char('y') => {
            if let Some(row) = view.rows.get(view.selected) {
                match crate::clipboard::copy(&crate::activity::summary(row)) {
                    Ok(()) => state.notice = Some("activity summary copied".into()),
                    Err(error) => state.notice = Some(format!("cannot copy activity: {error}")),
                }
            }
        }
        KeyCode::Char('d') => {
            if let Some(row) = view.rows.get(view.selected) {
                if row.has_diff {
                    let turn = row.turn;
                    state.activity = Some(view);
                    handle_command(
                        state,
                        store,
                        engine_command_sender,
                        &format!("/review {turn}"),
                    );
                } else {
                    state.notice = Some(format!("no diff for turn {}", row.turn));
                    state.activity = Some(view);
                }
            }
            return;
        }
        _ => {}
    }
    state.activity = Some(view);
}

fn handle_review_key(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    key: KeyEvent,
) {
    let Some(mut review) = state.review.take() else {
        return;
    };

    if let Some(input) = review.note_input.as_mut() {
        match key.code {
            KeyCode::Esc => review.note_input = None,
            KeyCode::Enter => {
                let body = input.trim().to_string();
                if !body.is_empty() && !review.rows.is_empty() {
                    let row = &review.rows[review.selected.min(review.rows.len() - 1)];
                    let saved = store.lock().unwrap().add_review_note(
                        &state.thread.id,
                        review.turn,
                        &row.path,
                        row.line_number,
                        row.added,
                        &body,
                        &review.fingerprint,
                    );
                    match saved {
                        Ok(id) => review.notes.push(ReviewNote {
                            id,
                            path: row.path.clone(),
                            line: row.line_number,
                            added: row.added,
                            body,
                        }),
                        Err(error) => {
                            state.notice = Some(format!("cannot save review note: {error}"));
                        }
                    }
                }
                review.note_input = None;
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char('y') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                match crate::clipboard::copy(input) {
                    Ok(()) => state.notice = Some("note copied".into()),
                    Err(error) => state.notice = Some(format!("cannot copy note: {error}")),
                }
            }
            KeyCode::Char(character) => {
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    input.push(character);
                }
            }
            _ => {}
        }
        state.review = Some(review);
        return;
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return,
        KeyCode::Up | KeyCode::Char('k') => {
            review.selected = review.selected.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if !review.rows.is_empty() {
                review.selected = (review.selected + 1).min(review.rows.len() - 1);
            }
        }
        KeyCode::PageUp => {
            review.selected = review.selected.saturating_sub(10);
        }
        KeyCode::PageDown => {
            if !review.rows.is_empty() {
                review.selected = (review.selected + 10).min(review.rows.len() - 1);
            }
        }
        KeyCode::Char('y') => {
            if let Some(row) = review.rows.get(review.selected) {
                let sign = if row.added {
                    "+"
                } else if row.removed {
                    "-"
                } else {
                    " "
                };
                let text = format!("{}:{} {} {}", row.path, row.line_number, sign, row.text);
                match crate::clipboard::copy(&text) {
                    Ok(()) => state.notice = Some("review row copied".into()),
                    Err(error) => state.notice = Some(format!("cannot copy review row: {error}")),
                }
            }
        }
        KeyCode::Char('n') => {
            if let Some(row) = review.rows.get(review.selected) {
                if row.added || row.removed {
                    review.note_input = Some(String::new());
                } else {
                    state.notice = Some("notes anchor added or removed lines only".into());
                }
            }
        }
        KeyCode::Char('[') => {
            if let Some(index) = previous_file_row(&review.rows, review.selected) {
                review.selected = index;
            }
        }
        KeyCode::Char(']') => {
            if let Some(index) = next_file_row(&review.rows, review.selected) {
                review.selected = index;
            }
        }
        KeyCode::Char('d') => {
            if let Some(row) = review.rows.get(review.selected) {
                let ids: Vec<i64> = review
                    .notes
                    .iter()
                    .filter(|note| {
                        note.path == row.path
                            && note.line == row.line_number
                            && note.added == row.added
                    })
                    .map(|note| note.id)
                    .collect();
                if !ids.is_empty() {
                    match store
                        .lock()
                        .unwrap()
                        .delete_review_notes(&state.thread.id, &ids)
                    {
                        Ok(()) => review.notes.retain(|note| !ids.contains(&note.id)),
                        Err(error) => {
                            state.notice = Some(format!("cannot delete review note: {error}"));
                        }
                    }
                }
            }
        }
        KeyCode::Char('s') => {
            if review.notes.is_empty() {
                state.notice =
                    Some("no review notes to send yet; press n on a changed line".into());
                state.review = Some(review);
                return;
            }
            let count = review.notes.len();
            let ids: Vec<i64> = review.notes.iter().map(|note| note.id).collect();
            let text = format_review_notes(review.turn, &review.notes);
            let steering = state.running;
            dispatch_message(state, store, engine_command_sender, text, false);
            let marked = store
                .lock()
                .unwrap()
                .mark_review_notes_sent(&state.thread.id, &ids);
            state.notice = Some(match marked {
                Ok(()) if steering => {
                    format!("steering {count} review note(s) into the current turn")
                }
                Ok(()) => format!("sent {count} review note(s)"),
                Err(error) => {
                    format!("sent {count} review note(s), but could not mark them sent: {error}")
                }
            });
            return;
        }
        _ => {}
    }

    state.review = Some(review);
}

fn handle_orchestration_key(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, key: KeyEvent) {
    let Some(worker_count) = state
        .orchestration_report
        .as_ref()
        .map(|report| report.tasks.len())
    else {
        return;
    };
    if state.orchestration_integrating
        || state.orchestration_shipping
        || state.orchestration_reviewing
    {
        return;
    }
    if state.orchestration_confirm_integrate {
        match key.code {
            KeyCode::Enter => start_integration(state),
            KeyCode::Esc => {
                state.orchestration_confirm_integrate = false;
                state.notice = Some("integration cancelled".into());
            }
            _ => {}
        }
        return;
    }
    if state.orchestration_confirm_ship {
        match key.code {
            KeyCode::Enter => start_shipping(state),
            KeyCode::Esc => {
                state.orchestration_confirm_ship = false;
                state.notice = Some("ship cancelled".into());
            }
            _ => {}
        }
        return;
    }
    if state.orchestration_confirm_review {
        match key.code {
            KeyCode::Enter => start_review(state),
            KeyCode::Esc => {
                state.orchestration_confirm_review = false;
                state.notice = Some("review cancelled".into());
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            state.orchestration_report = None;
            state.orchestration_scroll = 0;
            state.orchestration_selected = 0;
            state.orchestration_confirm_integrate = false;
            state.orchestration_confirm_ship = false;
            state.orchestration_confirm_review = false;
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.orchestration_selected = state.orchestration_selected.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if worker_count > 0 {
                state.orchestration_selected =
                    (state.orchestration_selected + 1).min(worker_count - 1);
            }
        }
        KeyCode::PageUp => {
            state.orchestration_scroll = state.orchestration_scroll.saturating_sub(10);
        }
        KeyCode::PageDown => {
            state.orchestration_scroll = state.orchestration_scroll.saturating_add(10);
        }
        KeyCode::Char('i') => {
            let integrable = state
                .orchestration_report
                .as_ref()
                .map(|report| {
                    report
                        .tasks
                        .iter()
                        .filter(|task| task.status == "completed" && task.commit.is_some())
                        .count()
                })
                .unwrap_or(0);
            if integrable == 0 {
                state.notice = Some("no completed worker commits to integrate".into());
            } else {
                state.orchestration_confirm_integrate = true;
                state.notice = Some(format!(
                    "merge {integrable} worker branch(es) into the source checkout?"
                ));
            }
        }
        KeyCode::Char('r') => {
            let reviewable = state
                .orchestration_report
                .as_ref()
                .map(|report| {
                    report
                        .tasks
                        .iter()
                        .filter(|task| task.status == "completed" && task.commit.is_some())
                        .count()
                })
                .unwrap_or(0);
            if reviewable == 0 {
                state.notice = Some("no completed worker commits to review".into());
            } else {
                state.orchestration_confirm_review = true;
                state.notice = Some(format!(
                    "run the reviewer over {reviewable} completed commit(s)?"
                ));
            }
        }
        KeyCode::Char('a') => {
            let Some(run_id) = state
                .orchestration_report
                .as_ref()
                .map(|report| report.run_id.clone())
            else {
                return;
            };
            let result = {
                let guard = store.lock().unwrap();
                orchestrate::archive(&guard, &run_id)
            };
            match result {
                Ok(run_id) => {
                    let short = &run_id[..8.min(run_id.len())];
                    record_orchestration_message(
                        state,
                        format!("run {short} archived; worktrees remain"),
                    );
                    state.notice = Some(format!(
                        "archived run {short}; worktrees remain, use baton worktrees --clean --run {short}"
                    ));
                    state.orchestration_report = None;
                    state.orchestration_scroll = 0;
                    state.orchestration_selected = 0;
                    state.orchestration_confirm_integrate = false;
                    state.orchestration_confirm_ship = false;
                    state.orchestration_confirm_review = false;
                }
                Err(error) => state.notice = Some(format!("cannot archive run: {error}")),
            }
        }
        KeyCode::Char('p') => {
            let shippable = state
                .orchestration_report
                .as_ref()
                .map(|report| {
                    report
                        .tasks
                        .iter()
                        .filter(|task| {
                            task.status == "completed"
                                && task.commit.is_some()
                                && task.pr_url.is_none()
                        })
                        .count()
                })
                .unwrap_or(0);
            if shippable == 0 {
                state.notice = Some("no completed worker commits to ship".into());
            } else {
                state.orchestration_confirm_ship = true;
                state.notice = Some(format!(
                    "push {shippable} worker branch(es) and open pull requests?"
                ));
            }
        }
        KeyCode::Enter => {
            let thread_id = state
                .orchestration_report
                .as_ref()
                .and_then(|report| report.tasks.get(state.orchestration_selected))
                .and_then(|task| task.thread_id.clone());
            match thread_id {
                Some(thread_id) => {
                    let thread = store.lock().unwrap().get_thread(&thread_id).unwrap_or(None);
                    match thread {
                        Some(thread) => {
                            state.orchestration_report = None;
                            state.orchestration_scroll = 0;
                            state.orchestration_selected = 0;
                            load_thread_state(state, store, thread);
                        }
                        None => {
                            state.notice =
                                Some(format!("worker thread {thread_id} no longer exists"));
                        }
                    }
                }
                None => {
                    state.notice = Some("worker has no thread (it never started)".into());
                }
            }
        }
        _ => {}
    }
}

fn handle_composer_key(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    key: KeyEvent,
) {
    ensure_file_reference_index(state);
    let suggestions = suggestions_for(state);
    let clamped = state
        .suggestion_index
        .min(suggestions.len().saturating_sub(1));
    let force_newline = (key.code == KeyCode::Enter
        && key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT))
        || (key.code == KeyCode::Char('j') && key.modifiers.contains(KeyModifiers::CONTROL));
    if force_newline {
        state.insert_input_char('\n');
        state.suggestion_index = 0;
        state.esc_primed = false;
        state.prompt_history_index = None;
        return;
    }

    let typed = state.input.trim().to_string();
    if key.code == KeyCode::Enter && is_exact_retry_turn(&typed) {
        state.set_input(String::new());
        handle_command(state, store, engine_command_sender, &typed);
        return;
    }

    if !suggestions.is_empty() {
        match key.code {
            KeyCode::Up => {
                state.suggestion_index = if clamped == 0 {
                    suggestions.len() - 1
                } else {
                    clamped - 1
                };
                return;
            }
            KeyCode::Down => {
                state.suggestion_index = (clamped + 1) % suggestions.len();
                return;
            }
            KeyCode::Tab => {
                if let Some(suggestion) = suggestions.get(clamped) {
                    apply_suggestion(state, suggestion);
                }
                return;
            }
            KeyCode::Enter => {
                let exact = suggestions
                    .iter()
                    .any(|suggestion| suggestion.insert == typed);
                if exact || is_complete_command(&typed) {
                    state.set_input(String::new());
                    handle_command(state, store, engine_command_sender, &typed);
                } else if let Some(suggestion) = suggestions.get(clamped) {
                    apply_suggestion(state, suggestion);
                }
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Enter => {
            let text = state.input.trim().to_string();
            if text.is_empty() {
                if state.queued_messages.is_empty() {
                    return;
                }
                if state.running || state.orchestration_pending {
                    state.notice =
                        Some("wait for the current work to finish before sending the queue".into());
                    return;
                }
                let next = store
                    .lock()
                    .unwrap()
                    .pop_queued_message(&state.thread.id)
                    .unwrap_or(None);
                let Some(next) = next else {
                    return;
                };
                state.queued_messages = store
                    .lock()
                    .unwrap()
                    .list_queued_messages(&state.thread.id)
                    .unwrap_or_default();
                dispatch_message(state, store, engine_command_sender, next, false);
                return;
            }
            state.set_input(String::new());
            state.suggestion_index = 0;
            state.esc_primed = false;
            dispatch_message(state, store, engine_command_sender, text, true);
        }
        KeyCode::Backspace => {
            state.backspace_input();
            state.suggestion_index = 0;
            state.esc_primed = false;
            state.selection = None;
            state.selection_anchor = None;
            state.prompt_history_index = None;
        }
        KeyCode::Delete => {
            state.delete_input();
            state.suggestion_index = 0;
            state.esc_primed = false;
            state.prompt_history_index = None;
        }
        KeyCode::Left => {
            state.input_cursor = state.input_cursor.saturating_sub(1);
            state.selection = None;
            state.selection_anchor = None;
        }
        KeyCode::Right => {
            let length = state.input.chars().count();
            state.input_cursor = (state.input_cursor + 1).min(length);
            state.selection = None;
            state.selection_anchor = None;
        }
        KeyCode::Home => {
            let (start, _) = state.cursor_line_bounds();
            state.input_cursor = start;
            state.selection = None;
            state.selection_anchor = None;
        }
        KeyCode::End => {
            let (_, end) = state.cursor_line_bounds();
            state.input_cursor = end;
            state.selection = None;
            state.selection_anchor = None;
        }
        // Claude Code style recall: with an empty input (or while already
        // recalling), Up walks back through this project's prompt history
        // and Down walks forward. Otherwise the arrows scroll the transcript.
        KeyCode::Up
            if !state.prompt_history.is_empty()
                && (state.input.is_empty() || state.prompt_history_index.is_some()) =>
        {
            if !state.prompt_history.is_empty() {
                let next = match state.prompt_history_index {
                    None => state.prompt_history.len() - 1,
                    Some(0) => 0,
                    Some(index) => index - 1,
                };
                state.set_input(state.prompt_history[next].clone());
                state.prompt_history_index = Some(next);
                state.esc_primed = false;
            }
        }
        KeyCode::Down if state.prompt_history_index.is_some() => {
            let index = state.prompt_history_index.unwrap() + 1;
            if index >= state.prompt_history.len() {
                state.set_input(String::new());
                state.prompt_history_index = None;
            } else {
                state.set_input(state.prompt_history[index].clone());
                state.prompt_history_index = Some(index);
            }
        }
        KeyCode::Up => {
            state.scroll_offset += 1;
        }
        KeyCode::Down => {
            state.scroll_offset = state.scroll_offset.saturating_sub(1);
        }
        KeyCode::PageUp => {
            state.scroll_offset += 10;
        }
        KeyCode::PageDown => {
            state.scroll_offset = state.scroll_offset.saturating_sub(10);
        }
        KeyCode::Esc => {
            if state.running {
                let _ = engine_command_sender.send(EngineCommand::Interrupt {
                    thread_id: state.thread.id.clone(),
                });
                state.notice = Some("interrupting...".into());
            } else if state.input.is_empty() {
                if state.esc_primed {
                    state.esc_primed = false;
                    state.overlay = Overlay::RewindPicker {
                        selected: 0,
                        native: false,
                    };
                } else {
                    state.esc_primed = true;
                }
            } else {
                state.set_input(String::new());
                state.prompt_history_index = None;
                state.notice = Some("composer cleared".into());
            }
        }
        KeyCode::Char(character) => {
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                state.insert_input_char(character);
                state.suggestion_index = 0;
                state.esc_primed = false;
                state.selection = None;
                state.selection_anchor = None;
                state.prompt_history_index = None;
            }
        }
        _ => {}
    }
}

const MULTI_USAGE: &str = "usage: /multi [--worktrees] <provider> [<provider> ...] <prompt>";

#[derive(Debug, PartialEq, Eq)]
struct MultiArgs {
    worktrees: bool,
    providers: Vec<ProviderId>,
    prompt: String,
}

fn parse_multi_args(args: &[String]) -> std::result::Result<MultiArgs, String> {
    let mut start = 0usize;
    let worktrees = matches!(
        args.first().map(String::as_str),
        Some("--worktrees") | Some("--wt")
    );
    if worktrees {
        start = 1;
    }
    let mut providers: Vec<ProviderId> = Vec::new();
    let mut prompt_parts: Vec<String> = Vec::new();
    for arg in &args[start..] {
        match ProviderId::parse(arg) {
            Some(provider) if prompt_parts.is_empty() => {
                if !providers.contains(&provider) {
                    providers.push(provider);
                }
            }
            _ => prompt_parts.push(arg.clone()),
        }
    }
    let prompt = prompt_parts.join(" ");
    if providers.is_empty() || prompt.trim().is_empty() {
        return Err(MULTI_USAGE.to_string());
    }
    Ok(MultiArgs {
        worktrees,
        providers,
        prompt,
    })
}

fn multi_worktree_plan(providers: &[ProviderId], prompt: &str) -> orchestrate::Plan {
    orchestrate::Plan {
        summary: Some("multi fan-out across isolated worktrees".to_string()),
        role_defaults_applied: false,
        tasks: providers
            .iter()
            .map(|provider| orchestrate::PlanTask {
                title: format!("multi {provider}"),
                provider: provider.as_str().to_string(),
                model: None,
                effort: None,
                prompt: prompt.to_string(),
            })
            .collect(),
    }
}

fn write_multi_worktree_plan(providers: &[ProviderId], prompt: &str) -> Result<String> {
    let path = std::env::temp_dir().join(format!("baton-multi-{}.json", uuid::Uuid::new_v4()));
    let plan = multi_worktree_plan(providers, prompt);
    std::fs::write(&path, serde_json::to_string_pretty(&plan)?)?;
    Ok(path.to_string_lossy().to_string())
}

fn submit(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    text: String,
) {
    let text = if let Some(goal) = &state.goal {
        if state.goal_paused {
            text
        } else {
            format!("[goal: {goal}]\n{text}")
        }
    } else {
        text
    };
    if let Some(pending) = handoff_preview(state, store, &text) {
        state.overlay = Overlay::HandoffPreview {
            pending: Box::new(pending),
        };
        state.set_input(String::new());
        return;
    }
    dispatch_submit(
        state,
        store,
        engine_command_sender,
        text,
        false,
        None,
        false,
    );
}

/// Builds the payload another provider would receive, so the user can see it
/// before it leaves the thread. Returns `None` when there is nothing to send.
fn handoff_preview(
    state: &TuiState,
    store: &Arc<Mutex<BatonStore>>,
    text: &str,
) -> Option<HandoffPrompt> {
    let (prior, session) = {
        let guard = store.lock().unwrap();
        let prior = guard.list_messages(&state.thread.id).ok()?;
        let session = guard
            .get_provider_session(&state.thread.id, state.thread.current_provider)
            .ok()?;
        (prior, session)
    };
    if prior.is_empty() {
        return None;
    }
    let covered_turn = session.as_ref().map(|row| row.covered_turn).unwrap_or(0);
    let unseen: Vec<&crate::store::MessageRow> = prior
        .iter()
        .filter(|message| message.turn > covered_turn)
        .collect();
    if unseen.is_empty() {
        return None;
    }
    let config = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let secrets = crate::redact::collect(
        config
            .providers
            .values()
            .filter_map(|provider| provider.api_key.as_deref()),
    );
    let messages: Vec<crate::handoff::HandoffMessage> = unseen
        .iter()
        .map(|message| crate::handoff::HandoffMessage {
            role: message.role.clone(),
            provider: message.provider.clone(),
            model: message.model.clone(),
            text: crate::redact::redact(&message.text, &secrets).into_owned(),
        })
        .collect();
    let git_status =
        crate::handoff::git_status_summary(std::path::Path::new(&state.thread.cwd), 50);
    let intro = if session.is_some() {
        crate::handoff::RESUME_INTRO
    } else {
        crate::handoff::NEW_HARNESS_INTRO
    };
    let payload = crate::handoff::handoff_prompt_with_intro(
        &state.thread.cwd,
        &state.thread.title,
        &messages,
        git_status.as_deref(),
        text,
        None,
        intro,
    );
    let payload = crate::skill_dispatch::prompt_for_provider_from(
        state.thread.current_provider,
        &payload,
        Some(crate::skill_dispatch::current_message(text)),
    );
    Some(HandoffPrompt {
        prompt: text.to_string(),
        payload,
        unseen: unseen.len(),
        provider: state.thread.current_provider,
    })
}

fn dispatch_submit(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    text: String,
    skip_handoff: bool,
    expected_provider: Option<ProviderId>,
    retry: bool,
) {
    remember_prompt(state, store, &text);
    let result = {
        let guard = store.lock().unwrap();
        ensure_persisted(&guard, &mut state.thread)
    };
    if let Err(error) = result {
        state.notice = Some(format!("cannot start turn: {error}"));
        return;
    }
    let thread_id = state.thread.id.clone();
    let permission_mode = state.permission_mode;
    state.persist_thread_state(store);
    let _ = engine_command_sender.send(EngineCommand::Submit {
        thread_id,
        text,
        permission_mode,
        skip_handoff,
        expected_provider,
        retry,
    });
}

fn retry_blocked_reason(
    state: &TuiState,
    store: &Arc<Mutex<BatonStore>>,
) -> std::result::Result<Option<String>, String> {
    if state.running {
        return Ok(Some(
            "wait for the current work to finish before retrying".into(),
        ));
    }
    if state.orchestration_pending {
        return Ok(Some(
            "wait for the current orchestration to finish before retrying".into(),
        ));
    }
    if state.native_rewind_running {
        return Ok(Some(
            "wait for the native rewind to finish before retrying".into(),
        ));
    }
    if !state.queued_messages.is_empty() {
        return Ok(Some(format!(
            "send or clear the {} queued message(s) before retrying",
            state.queued_messages.len()
        )));
    }
    let open = {
        let guard = store.lock().unwrap();
        let mut open = guard
            .thread_open_work(&state.thread.id)
            .map_err(|error| format!("cannot check turn ownership: {error}"))?;
        if open == Some(ThreadOpenWork::Orchestration) {
            orchestrate::reconcile_abandoned_runs(&guard)
                .map_err(|error| format!("cannot reconcile orchestration: {error}"))?;
            open = guard
                .thread_open_work(&state.thread.id)
                .map_err(|error| format!("cannot check turn ownership: {error}"))?;
        }
        open
    };
    match open {
        Some(ThreadOpenWork::Turn) => {
            return Ok(Some(
                "this thread still has an open turn; wait for settlement before retrying".into(),
            ));
        }
        Some(ThreadOpenWork::Queue) => {
            return Ok(Some(
                "this thread still has queued messages; send or clear them before retrying".into(),
            ));
        }
        Some(ThreadOpenWork::NativeRewind) => {
            return Ok(Some(
                "a provider-native rewind is still pending; finish that rewind before retrying"
                    .into(),
            ));
        }
        Some(ThreadOpenWork::Orchestration) => {
            return Ok(Some(
                "this thread is part of a running orchestration; inspect /runs and wait for it to finish before retrying"
                    .into(),
            ));
        }
        None => {}
    }
    Ok(None)
}

fn retry_turn_state_notice(store: &Arc<Mutex<BatonStore>>, thread_id: &str, turn: i64) -> String {
    let guard = store.lock().unwrap();
    match guard.get_turn_record(thread_id, turn) {
        Ok(Some(record)) if matches!(record.phase, TurnPhase::Failed | TurnPhase::Unverified) => {
            match guard.turn_has_user_message(thread_id, turn) {
                Ok(true) => format!("turn {turn} changed; run /retry again"),
                Ok(false) => {
                    format!("turn {turn} has no stored user prompt; it cannot be retried")
                }
                Err(error) => format!("cannot read turn {turn} prompt: {error}"),
            }
        }
        Ok(Some(record)) => format!(
            "turn {turn} is {}; only failed and unverified turns can be retried",
            record.phase.as_str()
        ),
        Ok(None) => format!("turn {turn} does not exist; /retry lists retryable turns"),
        Err(error) => format!("cannot read turn {turn}: {error}"),
    }
}

fn retry_turn(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    choice: RetryChoice,
) {
    let snapshot = choice;
    let turn = snapshot.turn;
    let fresh = match retry_choices(state, store) {
        Ok(choices) => choices,
        Err(error) => {
            state.notice = Some(error);
            return;
        }
    };
    let Some(choice) = fresh.into_iter().find(|choice| choice.turn == turn) else {
        state.notice = Some(retry_turn_state_notice(store, &state.thread.id, turn));
        return;
    };
    if choice != snapshot {
        state.notice = Some(format!(
            "turn {turn} changed while the picker was open; run /retry again"
        ));
        return;
    }
    match retry_blocked_reason(state, store) {
        Ok(Some(reason)) | Err(reason) => {
            state.notice = Some(reason);
            return;
        }
        Ok(None) => {}
    }
    if !choice.same_provider {
        state.notice = Some(format!(
            "turn {} used {}; switch back to {} before retrying",
            choice.turn, choice.provider, choice.provider
        ));
        return;
    }
    if let Some(covered) = choice.session_covered_turn {
        if covered > choice.turn {
            state.notice = Some(format!(
                "the native session already covers turn {covered}; retrying turn {} would run against later context",
                choice.turn
            ));
            return;
        }
    }
    let prompt =
        match store
            .lock()
            .unwrap()
            .retry_prompt(&state.thread.id, choice.turn, choice.message_id)
        {
            Ok(Some(prompt)) => prompt,
            Ok(None) => {
                state.notice = Some(format!(
                    "turn {} changed while the picker was open; run /retry again",
                    choice.turn
                ));
                return;
            }
            Err(error) => {
                state.notice = Some(format!("cannot read turn {} prompt: {error}", choice.turn));
                return;
            }
        };
    state.overlay = Overlay::None;
    let session_note = match choice.session_covered_turn {
        Some(covered) => format!("resuming the native session through turn {covered}"),
        None => "no native session; sending the stored prompt only".to_string(),
    };
    state.notice = Some(format!(
        "retrying turn {} as one turn on {}/{} · {} · mode {}",
        choice.turn,
        choice.current_provider,
        choice.effective_model,
        session_note,
        choice.permission_mode
    ));
    // A retry stays on the same provider. A cross-provider retry would need the
    // redacted handoff preview, so this slice refuses it instead of bypassing it.
    dispatch_submit(
        state,
        store,
        engine_command_sender,
        prompt,
        true,
        Some(choice.current_provider_id),
        true,
    );
}

fn settings_categories(state: &TuiState) -> Vec<SettingsCategory> {
    let mode_values = ["orchestrate", "single"];
    let default_mode = crate::config::get_default_session_mode(&state.home);
    let bell = crate::config::notifications(&state.home).bell;
    let mut categories = vec![
        SettingsCategory {
            label: "default session mode".to_string(),
            values: mode_values.iter().map(|value| value.to_string()).collect(),
            current: mode_values
                .iter()
                .position(|value| *value == default_mode.as_str())
                .unwrap_or(0),
            action: SettingsAction::DefaultMode,
        },
        SettingsCategory {
            label: "notifications bell".to_string(),
            values: vec!["off".to_string(), "on".to_string()],
            current: usize::from(bell),
            action: SettingsAction::Bell,
        },
    ];
    categories.extend(
        sync::settings_for_provider(state.thread.current_provider)
            .into_iter()
            .map(|(label, values)| SettingsCategory {
                label: label.to_string(),
                values: values.into_iter().map(str::to_string).collect(),
                current: 0,
                action: SettingsAction::ReadOnly,
            }),
    );
    categories
}

fn write_global_setting(
    state: &mut TuiState,
    action: SettingsAction,
    value: &str,
) -> std::result::Result<String, String> {
    let mut file = load_config_file_strict(&state.home)
        .map_err(|error| format!("cannot save config: {error}"))?
        .unwrap_or_default();
    let notice = match action {
        SettingsAction::DefaultMode => {
            let mode = SessionMode::parse(value)
                .ok_or_else(|| "invalid session mode choice".to_string())?;
            file.default_mode = Some(mode.as_str().to_string());
            format!("default session mode set to {mode}; applies to new sessions")
        }
        SettingsAction::Bell => {
            let enabled = value == "on";
            file.notifications.bell = enabled;
            format!("notifications bell {}", if enabled { "on" } else { "off" })
        }
        SettingsAction::ReadOnly => return Err("setting is read-only".to_string()),
    };
    save_config_file(&state.home, &file).map_err(|error| format!("cannot save config: {error}"))?;
    if action == SettingsAction::Bell {
        state.bell_enabled = value == "on";
    }
    Ok(notice)
}

fn handle_command(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    raw: &str,
) {
    let mut parts = raw.split_whitespace();
    let command = parts.next().unwrap_or("");
    let args: Vec<String> = parts.map(str::to_string).collect();
    match command {
        "/quit" | "/exit" => state.quit = true,
        "/help" => {
            if args.first().map(String::as_str) == Some("all") {
                state.notice = None;
                state.overlay = Overlay::Help { scroll: 0 };
            } else {
                state.notice = Some(HELP_SUMMARY.to_string());
            }
        }
        "/clear" => {
            state.diff_output = None;
            state.orchestration_report = None;
            state.orchestration_scroll = 0;
            state.orchestration_selected = 0;
            state.notice = None;
        }
        "/goal" => {
            if let Some(action) = args.first().map(String::as_str) {
                match action {
                    "clear" => {
                        state.set_goal_state(store, None, false);
                        state.notice = Some("goal cleared".into());
                    }
                    "pause" => {
                        if state.goal.is_none() {
                            state.notice =
                                Some("no goal to pause; set one with /goal <criteria>".into());
                        } else {
                            let goal = state.goal.clone();
                            state.set_goal_state(store, goal, true);
                            state.notice = Some("goal paused (not injected into new turns)".into());
                        }
                    }
                    "resume" => {
                        if state.goal.is_none() {
                            state.notice =
                                Some("no goal to resume; set one with /goal <criteria>".into());
                        } else {
                            let goal = state.goal.clone();
                            state.set_goal_state(store, goal, false);
                            state.notice = Some("goal resumed".into());
                        }
                    }
                    _ => {
                        let goal = args.join(" ");
                        state.set_goal_state(store, Some(goal.clone()), false);
                        state.notice = Some(format!("goal set: {goal}"));
                    }
                }
            } else {
                state.overlay = Overlay::GoalPicker { selected: 0 };
            }
        }
        "/find" => {
            let query = args.join(" ");
            if query.is_empty() {
                state.notice = Some("usage: /find <text>".into());
                return;
            }
            let query_lower = query.to_lowercase();
            let matches: Vec<String> = state
                .history
                .iter()
                .filter(|message| message.text.to_lowercase().contains(&query_lower))
                .map(|message| {
                    let speaker = if message.role == "user" {
                        "you"
                    } else {
                        "agent"
                    };
                    let context = message
                        .text
                        .lines()
                        .find(|line| line.to_lowercase().contains(&query_lower))
                        .unwrap_or("");
                    let start = context.to_lowercase().find(&query_lower).unwrap_or(0);
                    let begin = start.saturating_sub(30);
                    let end = (start + query_lower.len() + 50).min(context.len());
                    format!("  [{speaker}] ...{}...", &context[begin..end])
                })
                .collect();
            state.notice = Some(if matches.is_empty() {
                format!("no matches for \"{query}\"")
            } else {
                format!("found {} matches:\n{}", matches.len(), matches.join("\n"))
            });
        }
        "/copy" => {
            if args.is_empty() {
                let replies: Vec<ReplyChoice> = state
                    .history
                    .iter()
                    .rev()
                    .filter(|message| message.role == "assistant")
                    .enumerate()
                    .map(|(index, message)| ReplyChoice {
                        position: index + 1,
                        text: message.text.clone(),
                    })
                    .collect();
                if replies.is_empty() {
                    state.notice = Some("no assistant replies to copy yet".into());
                } else {
                    state.overlay = Overlay::CopyPicker {
                        selected: 0,
                        replies,
                    };
                }
                return;
            }
            let index = args
                .first()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1);
            let reply = state
                .history
                .iter()
                .rev()
                .filter(|message| message.role == "assistant")
                .nth(index - 1);
            match reply {
                Some(reply) => match crate::clipboard::copy(&reply.text) {
                    Ok(()) => {
                        state.notice = Some(format!(
                            "copied assistant reply {} ({} chars)",
                            index,
                            reply.text.chars().count()
                        ));
                    }
                    Err(error) => state.notice = Some(format!("cannot copy reply: {error}")),
                },
                None => {
                    state.notice = Some(format!("no assistant reply at position {index}"));
                }
            }
        }
        "/multi" => {
            let parsed = match parse_multi_args(&args) {
                Ok(parsed) => parsed,
                Err(message) => {
                    state.notice = Some(message);
                    return;
                }
            };
            if parsed.worktrees {
                if let Err(error) =
                    crate::worktree::repo_root(std::path::Path::new(&state.thread.cwd))
                {
                    state.notice = Some(format!(
                        "/multi --worktrees needs a git repository: {error}"
                    ));
                    return;
                }
                let plan_file = match write_multi_worktree_plan(&parsed.providers, &parsed.prompt) {
                    Ok(path) => path,
                    Err(error) => {
                        state.notice = Some(format!("cannot write multi plan: {error}"));
                        return;
                    }
                };
                request_orchestration(
                    state,
                    parsed.prompt,
                    parsed.providers.len(),
                    Some(plan_file),
                );
                return;
            }
            let valid_providers = parsed.providers;
            let prompt = parsed.prompt;
            state.notice = Some(format!(
                "sending to {} providers in parallel: {}",
                valid_providers.len(),
                valid_providers
                    .iter()
                    .map(|provider| provider.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            let mut threads = Vec::new();
            for provider in valid_providers.clone() {
                let thread = {
                    let guard = store.lock().unwrap();
                    let resolved =
                        resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
                    let model = resolved.for_provider(provider).model.clone();
                    let mut thread = guard.draft_thread(crate::store::NewThread {
                        title: format!("[multi] {prompt}"),
                        cwd: state.thread.cwd.clone(),
                        current_provider: provider,
                        current_model: Some(model),
                    });
                    // Draft threads are not persisted until a turn runs; the
                    // engine looks the thread up immediately, so create it now.
                    let _ = ensure_persisted(&guard, &mut thread);
                    let _ = guard.set_thread_permission_mode(&thread.id, state.permission_mode);
                    let _ =
                        guard.set_thread_goal(&thread.id, state.goal.as_deref(), state.goal_paused);
                    thread
                };
                threads.push(thread);
            }
            let children = threads
                .iter()
                .map(|thread| MultiChild {
                    thread_id: thread.id.clone(),
                    provider: thread.current_provider,
                    status: MultiStatus::Running,
                    reply: String::new(),
                    error: None,
                })
                .collect();
            for thread in &threads {
                let _ = engine_command_sender.send(EngineCommand::Submit {
                    thread_id: thread.id.clone(),
                    text: prompt.clone(),
                    permission_mode: state.permission_mode,
                    skip_handoff: false,
                    expected_provider: None,
                    retry: false,
                });
            }
            state.multi = Some(MultiView {
                prompt: prompt.clone(),
                selected: 0,
                children,
            });
            state.notice = Some(format!(
                "sent to {} providers in parallel: {} · esc closes the merged view",
                valid_providers.len(),
                valid_providers
                    .iter()
                    .map(|provider| provider.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        "/orchestrate" => {
            if args.is_empty() {
                state.overlay = Overlay::OrchestratePicker { selected: 0 };
                return;
            }
            match args.first().map(String::as_str) {
                Some("on") => {
                    state.set_session_mode(store, SessionMode::Orchestrate);
                    state.notice = Some("orchestrate mode: prompts spawn worker harnesses".into());
                    return;
                }
                Some("off") => {
                    state.set_session_mode(store, SessionMode::Single);
                    state.notice =
                        Some("single harness mode: prompts run on the current provider".into());
                    return;
                }
                _ => {}
            }
            match parse_orchestrate_args(&args) {
                Ok(parsed) => {
                    if parsed.plan_only {
                        request_orchestration_preview(
                            state,
                            parsed.goal,
                            parsed.max_tasks,
                            parsed.plan_file,
                        );
                    } else if parsed.plan_file.is_none()
                        && orchestrate::is_conversational_greeting(&parsed.goal)
                    {
                        submit(state, store, engine_command_sender, parsed.goal);
                    } else {
                        request_orchestration(
                            state,
                            parsed.goal,
                            parsed.max_tasks,
                            parsed.plan_file,
                        );
                    }
                }
                Err(message) => state.notice = Some(message),
            }
        }
        "/runs" => {
            let include_archived = args.first().map(|arg| arg == "--all").unwrap_or(false);
            let run_id = args.first().filter(|arg| *arg != "--all").cloned();
            if let Some(run_id) = run_id {
                let result = {
                    let guard = store.lock().unwrap();
                    orchestrate::report_from_rows(
                        &guard,
                        std::path::Path::new(&state.thread.cwd),
                        &run_id,
                    )
                };
                match result {
                    Ok(report) => open_run_report(state, report),
                    Err(error) => state.notice = Some(format!("cannot open run: {error}")),
                }
            } else {
                open_runs_picker(state, store, include_archived);
            }
        }
        "/status" => {
            let turns = store
                .lock()
                .unwrap()
                .list_turn_records(&state.thread.id)
                .unwrap_or_default();
            let turn_count = turns.len();
            let latest = turns.into_iter().last();
            let mut text = format!(
                "thread: {} {}\nprovider: {}/{}\neffort: {}\nsession: {}\nmode: {}",
                &state.thread.id[..8.min(state.thread.id.len())],
                state.thread.title,
                state.thread.current_provider,
                state.thread.current_model.as_deref().unwrap_or("-"),
                state
                    .thread
                    .reasoning_effort
                    .as_deref()
                    .unwrap_or("default"),
                state.thread.session_mode,
                state.permission_mode
            );
            match &state.goal {
                Some(goal) => {
                    let suffix = if state.goal_paused { " (paused)" } else { "" };
                    text.push_str(&format!("\ngoal: {goal}{suffix}"));
                }
                None => text.push_str("\ngoal: none"),
            }
            let open_turn = latest
                .as_ref()
                .map(|turn| !turn.phase.is_terminal())
                .unwrap_or(false);
            let latest_error = latest.as_ref().and_then(|turn| turn.error.clone());
            text.push_str(&format!(
                "\nturns: {}\nturn: {}\nqueue: {} waiting",
                turn_count,
                latest
                    .map(|turn| format!("{} {}", turn.turn, turn.phase.as_str()))
                    .unwrap_or_else(|| "none".into()),
                state.queued_messages.len()
            ));
            if let Some(error) = latest_error {
                let preview: String = error.chars().take(160).collect();
                text.push_str(&format!("\nerror: {preview}"));
            }
            if open_turn {
                text.push_str("\nnote: open turn may be stale; /turns shows history");
            }
            if !state.adapter_lifecycles.is_empty() {
                let mut adapters: Vec<(String, String)> = state
                    .adapter_lifecycles
                    .iter()
                    .map(|(provider, lifecycle)| (provider.to_string(), lifecycle.describe()))
                    .collect();
                adapters.sort();
                text.push_str(&format!(
                    "\nadapters: {}",
                    adapters
                        .iter()
                        .map(|(provider, state)| format!("{provider}={state}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            state.notice = Some(text);
        }
        "/turns" => {
            let turns = store
                .lock()
                .unwrap()
                .list_turn_records(&state.thread.id)
                .unwrap_or_default();
            if turns.is_empty() {
                state.notice = Some("no turn records yet".into());
            } else {
                let mut text = format!("turns: {}", turns.len());
                let mut has_open = false;
                for turn in turns.iter().rev().take(12) {
                    if !turn.phase.is_terminal() {
                        has_open = true;
                    }
                    let ended = turn.ended_at.as_deref().unwrap_or("open");
                    let error = turn
                        .error
                        .as_deref()
                        .map(|error| format!(" · {error}"))
                        .unwrap_or_default();
                    text.push_str(&format!(
                        "\n  {} {} · ended {}{}",
                        turn.turn,
                        turn.phase.as_str(),
                        ended,
                        error
                    ));
                }
                if has_open {
                    text.push_str("\n\nopen turn may be stale; /status shows the guard details");
                }
                state.notice = Some(text);
            }
        }
        "/activity" => {
            let rows = {
                let store = store.lock().unwrap();
                let turns = store
                    .list_turn_records(&state.thread.id)
                    .unwrap_or_default();
                let messages = store.list_messages(&state.thread.id).unwrap_or_default();
                let usage = store.list_usage(Some(&state.thread.id)).unwrap_or_default();
                crate::activity::build(&state.thread, &turns, &messages, &usage)
            };
            if rows.is_empty() {
                state.notice = Some("no turns yet; run a turn, then /activity".into());
            } else {
                state.activity = Some(ActivityView {
                    selected: rows.len() - 1,
                    expanded: false,
                    rows,
                });
            }
        }
        "/commands" => {
            let turn = match args.first() {
                None => None,
                Some(value) => match value.parse::<i64>() {
                    Ok(turn) => Some(turn),
                    Err(_) => {
                        state.notice = Some("usage: /commands [turn]".into());
                        return;
                    }
                },
            };
            let commands = tool_messages(state, turn);
            if commands.is_empty() {
                state.notice = Some(match turn {
                    Some(turn) => format!("no tool calls for turn {turn}"),
                    None => "no tool calls recorded yet; run a turn, then /commands".to_string(),
                });
            } else {
                state.overlay = Overlay::CommandList {
                    selected: commands.len() - 1,
                    expanded: false,
                    turn,
                };
            }
        }
        "/agents" => {
            let stored = store
                .lock()
                .unwrap()
                .list_subagents(&state.thread.id)
                .unwrap_or_default();
            let mut entries = stored
                .iter()
                .map(|row| AgentEntry {
                    id: row.call_id.clone(),
                    label: match row.detail.as_deref() {
                        Some(detail) if !detail.is_empty() => {
                            format!("{} · {detail}", row.name)
                        }
                        _ => row.name.clone(),
                    },
                    status: row.status.clone(),
                    turn: row.turn,
                    live: false,
                })
                .collect::<Vec<_>>();
            if entries.is_empty() {
                entries = agent_entries(state);
            }
            for live in &state.live_subagents {
                let duplicate = live.id.as_deref().is_some_and(|id| {
                    entries
                        .iter()
                        .any(|entry| entry.id.as_deref() == Some(id))
                });
                if !duplicate {
                    entries.push(live.clone());
                }
            }
            if entries.is_empty() {
                state.overlay = Overlay::None;
                state.notice = Some(
                    "no subagent tool calls in this thread; Claude Task calls appear here"
                        .to_string(),
                );
            } else {
                state.overlay = Overlay::AgentsPicker {
                    selected: 0,
                    entries,
                };
            }
        }
        "/queue" => {
            let action = args.first().map(String::as_str).unwrap_or("");
            match action {
                "clear" => {
                    state.queued_messages.clear();
                    match store.lock().unwrap().clear_queued_messages(&state.thread.id) {
                        Ok(()) => state.notice = Some("queue cleared".into()),
                        Err(error) => state.notice = Some(format!("cannot clear queue: {error}")),
                    }
                }
                "send" => {
                    let Some(index) = parse_queue_index(args.get(1), state.queued_messages.len()) else {
                        state.notice = Some(format!(
                            "usage: /queue send <1-{}>",
                            state.queued_messages.len().max(1)
                        ));
                        return;
                    };
                    if !send_queued_item(state, store, engine_command_sender, index) {
                        state.notice = Some("queue: no item at that position".into());
                    }
                }
                "edit" => {
                    let Some(index) = parse_queue_index(args.get(1), state.queued_messages.len()) else {
                        state.notice = Some("usage: /queue edit <n> <text>".into());
                        return;
                    };
                    let text = args.get(2..).unwrap_or(&[]).join(" ");
                    if text.trim().is_empty() {
                        state.notice = Some("usage: /queue edit <n> <text>".into());
                        return;
                    }
                    let mut messages = state.queued_messages.clone();
                    messages[index] = text;
                    match store.lock().unwrap().replace_queued_messages(&state.thread.id, &messages) {
                        Ok(()) => {
                            state.queued_messages = messages;
                            state.notice = Some(format!("edited queued item {}", index + 1));
                        }
                        Err(error) => state.notice = Some(format!("cannot edit the queue: {error}")),
                    }
                }
                "move" => {
                    let from = parse_queue_index(args.get(1), state.queued_messages.len());
                    let to = parse_queue_index(args.get(2), state.queued_messages.len());
                    let (Some(from), Some(to)) = (from, to) else {
                        state.notice = Some("usage: /queue move <from> <to>".into());
                        return;
                    };
                    let mut messages = state.queued_messages.clone();
                    let item = messages.remove(from);
                    messages.insert(to, item);
                    match store.lock().unwrap().replace_queued_messages(&state.thread.id, &messages) {
                        Ok(()) => {
                            state.queued_messages = messages;
                            state.notice = Some(format!("moved queued item {} to {}", from + 1, to + 1));
                        }
                        Err(error) => state.notice = Some(format!("cannot reorder the queue: {error}")),
                    }
                }
                "" => {
                    if state.queued_messages.is_empty() {
                        state.notice = Some("queue: empty".into());
                    } else {
                        state.overlay = Overlay::QueuePicker {
                            selected: 0,
                            clear_armed: false,
                        };
                    }
                }
                _ => state.notice = Some("usage: /queue · /queue send <n> · /queue edit <n> <text> · /queue move <from> <to> · /queue clear".into()),
            }
        }
        "/git" => match args.first().map(String::as_str) {
            None => open_git_picker(state, store),
            Some("status") => open_git_status(state),
            Some("commit") => {
                let mut rest = args[1..].to_vec();
                let mode = if rest.first().map(String::as_str) == Some("--staged") {
                    rest.remove(0);
                    crate::git_workflow::CommitMode::Staged
                } else {
                    crate::git_workflow::CommitMode::All
                };
                if rest.first().map(String::as_str) == Some("--") {
                    rest.remove(0);
                }
                if let Some(position) = rest.iter().position(|arg| arg == "--") {
                    rest = rest[position + 1..].to_vec();
                }
                let message = if rest.is_empty() {
                    None
                } else {
                    Some(rest.join(" "))
                };
                open_git_confirm(state, store, mode, message.as_deref());
            }
            Some("push") => open_git_push_picker(state, store),
            Some("checks") => open_git_checks(state),
            Some("pr") => {
                let title = if args.len() > 1 {
                    Some(args[1..].join(" "))
                } else {
                    None
                };
                open_git_pr_confirm(state, store, title.as_deref());
            }
            Some("review") => {
                let Some(action) = args
                    .get(1)
                    .and_then(|value| crate::git_workflow::PrReviewAction::parse(value))
                else {
                    state.overlay = Overlay::GitReviewPicker { selected: 0 };
                    return;
                };
                let body = if args.len() > 2 {
                    Some(args[2..].join(" "))
                } else {
                    None
                };
                open_git_review_confirm(state, action, body.as_deref());
            }
            Some("merge") => {
                let Some(method) = args
                    .get(1)
                    .and_then(|value| crate::git_workflow::PrMergeMethod::parse(value))
                else {
                    state.overlay = Overlay::GitMergePicker { selected: 0 };
                    return;
                };
                open_git_merge_confirm(state, method);
            }
            Some(other) => {
                state.notice = Some(git_line(&format!(
                    "unknown /git action: {other} · usage: /git status|commit [--staged] [--] [message]|push|checks|pr [title]"
                )));
            }
        },
        "/compact" => {
            let messages: Vec<(String, String)> = state
                .history
                .iter()
                .map(|message| (message.role.clone(), message.text.clone()))
                .collect();
            if messages.len() < 4 {
                state.notice = Some("not enough conversation to compact".into());
            } else {
                let summary = crate::memory::build_compact_summary(&messages, 8000);
                let thread_id = state.thread.id.clone();
                let next_turn = store
                    .lock()
                    .unwrap()
                    .next_turn_number(&thread_id)
                    .unwrap_or(1);
                {
                    let guard = store.lock().unwrap();
                    let _ = guard.rewind_thread(&thread_id, 1);
                    let _ = guard.add_message(&thread_id, next_turn, "user", None, None, "compact");
                    let _ =
                        guard.add_message(&thread_id, next_turn, "assistant", None, None, &summary);
                }
                state.history = store
                    .lock()
                    .unwrap()
                    .list_messages(&thread_id)
                    .unwrap_or_default();
                state.scroll_offset = 0;
                state.notice = Some(format!("compacted {} messages", messages.len()));
            }
        }
        "/context" => {
            let messages: Vec<&crate::store::MessageRow> = state.history.iter().collect();
            let total_chars: usize = messages.iter().map(|message| message.text.len()).sum();
            let streaming_chars = state.streaming_text.len();
            let usage_rows = store
                .lock()
                .unwrap()
                .list_usage(Some(&state.thread.id))
                .unwrap_or_default();
            let usage_line = if usage_rows.is_empty() {
                "no token usage recorded".to_string()
            } else {
                format_usage_line(&sum_usage(&usage_rows))
            };
            state.notice = Some(format!(
                "context: {} messages, {:.1}k chars history, {:.1}k chars streaming\ntokens: {usage_line}",
                messages.len(),
                total_chars as f64 / 1000.0,
                streaming_chars as f64 / 1000.0
            ));
        }
        "/init" => match crate::memory::init_memory_file(std::path::Path::new(&state.thread.cwd)) {
            Ok(result) => state.notice = Some(result),
            Err(error) => state.notice = Some(format!("cannot create memory file: {error}")),
        },
        "/memory" => {
            if !args.is_empty() {
                state.notice = Some("usage: /memory".into());
            } else {
                open_memory_picker(state, 0);
            }
        }
        "/export" => {
            let lines: Vec<String> = state
                .history
                .iter()
                .map(|message| {
                    let speaker = if message.role == "user" {
                        "you"
                    } else {
                        message.provider.as_deref().unwrap_or("assistant")
                    };
                    format!("[{speaker}]\n{}", message.text)
                })
                .collect();
            if lines.is_empty() {
                state.notice = Some("nothing to export".into());
            } else {
                let export_path = std::env::temp_dir().join(format!(
                    "baton-export-{}.md",
                    state.thread.id[..8].to_string()
                ));
                match std::fs::write(&export_path, lines.join("\n\n---\n\n")) {
                    Ok(()) => state.notice = Some(format!("exported to {}", export_path.display())),
                    Err(error) => state.notice = Some(format!("export failed: {error}")),
                }
            }
        }
        "/roles" => match crate::roles::load(&state.home) {
            Ok(registry) => {
                state.overlay = Overlay::RolesPicker {
                    selected: 0,
                    roles: registry.roles,
                };
            }
            Err(error) => state.notice = Some(format!("cannot load roles: {error}")),
        },
        "/settings" => {
            let categories = settings_categories(state);
            let value_index = categories
                .first()
                .map(|category| category.current)
                .unwrap_or(0);
            state.overlay = Overlay::SettingsPicker {
                provider: state.thread.current_provider,
                categories,
                category_index: 0,
                value_index,
            };
        }
        "/mcp" => {
            if let Some(action) = args.first().map(String::as_str) {
                handle_mcp_command(state, action, &args[1..]);
            } else {
                state.overlay = Overlay::McpPicker { selected: 0 };
            }
        }
        "/skills" => {
            let skills: Vec<(String, String)> = sync::scan_skills()
                .into_iter()
                .map(|skill| (skill.name, skill.source))
                .collect();
            if skills.is_empty() {
                state.notice = Some(
                    "no skills found in the configured Claude or Codex skill directories".into(),
                );
            } else {
                state.overlay = Overlay::SkillsPicker {
                    selected: 0,
                    skills,
                };
            }
        }
        "/switch" => {
            let target = args.first().map(String::as_str);
            match target.and_then(ProviderId::parse) {
                None => state.overlay = Overlay::SwitchPicker { selected: 0 },
                Some(provider) => perform_switch(state, store, provider, args.get(1).cloned()),
            }
        }
        "/model" => match args.first() {
            None => open_model_picker(
                state,
                store,
                engine_command_sender,
                state.thread.current_provider,
            ),
            Some(model) => {
                let result = {
                    let guard = store.lock().unwrap();
                    ensure_persisted(&guard, &mut state.thread)
                        .and_then(|()| guard.set_thread_model(&state.thread.id, model))
                };
                match result {
                    Ok(()) => {
                        state.thread.current_model = Some(model.clone());
                        state.notice = Some(format!("model set to {model}"));
                    }
                    Err(error) => state.notice = Some(format!("cannot set model: {error}")),
                }
            }
        },
        "/effort" => match args.first().map(String::as_str) {
            None => {
                let levels = ["default", "low", "medium", "high", "xhigh", "max"];
                let selected = state
                    .thread
                    .reasoning_effort
                    .as_deref()
                    .and_then(|effort| levels.iter().position(|level| *level == effort))
                    .unwrap_or(0);
                state.overlay = Overlay::EffortPicker { selected };
            }
            Some(value) if matches!(value, "off" | "default" | "none") => {
                let result = {
                    let guard = store.lock().unwrap();
                    ensure_persisted(&guard, &mut state.thread)
                        .and_then(|()| guard.set_thread_effort(&state.thread.id, None))
                };
                match result {
                    Ok(()) => {
                        state.thread.reasoning_effort = None;
                        state.banner_cache.borrow_mut().take();
                        state.notice = Some("reasoning effort cleared".into());
                    }
                    Err(error) => state.notice = Some(format!("cannot clear effort: {error}")),
                }
            }
            Some(value) if !EFFORT_VALUES.contains(&value.to_ascii_lowercase().as_str()) => {
                let selected = state
                    .thread
                    .reasoning_effort
                    .as_deref()
                    .and_then(|effort| EFFORT_VALUES.iter().position(|level| *level == effort))
                    .unwrap_or(0);
                state.overlay = Overlay::EffortPicker { selected };
                state.notice = Some(format!(
                    "unknown effort {value}; choose default, low, medium, high, xhigh, or max"
                ));
            }
            Some(value) => match normalize_reasoning_effort(value) {
                Some(effort) if state.thread.current_provider.supports_effort() => {
                    let result = {
                        let guard = store.lock().unwrap();
                        ensure_persisted(&guard, &mut state.thread)
                            .and_then(|()| guard.set_thread_effort(&state.thread.id, Some(&effort)))
                    };
                    match result {
                        Ok(()) => {
                            state.thread.reasoning_effort = Some(effort.clone());
                            state.banner_cache.borrow_mut().take();
                            state.notice = Some(format!("reasoning effort set to {effort}"));
                        }
                        Err(error) => state.notice = Some(format!("cannot set effort: {error}")),
                    }
                }
                Some(_) => {
                    state.notice = Some(format!(
                        "{} does not support reasoning effort; use codex or claude",
                        state.thread.current_provider
                    ));
                }
                None => {
                    state.notice = Some("usage: /effort low|medium|high|xhigh|max|default".into());
                }
            },
        },
        "/mode" => {
            if let Some(mode) = args
                .first()
                .map(String::as_str)
                .and_then(PermissionMode::parse)
            {
                state.apply_permission_mode(store, mode);
                state.notice = Some(format!("permission mode: {mode}"));
            } else {
                state.overlay = Overlay::ModePicker { selected: 0 };
            }
        }
        "/auth" => {
            let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
            match (
                args.first().map(String::as_str),
                args.get(1).map(String::as_str),
            ) {
                (None, _) => {
                    state.overlay = Overlay::AuthPicker { selected: 0 };
                }
                (Some(provider), Some(mode)) => {
                    let provider = match ProviderId::parse(provider) {
                        Some(provider) => provider,
                        None => {
                            state.notice = Some(format!("usage: /{}", auth_usage()));
                            return;
                        }
                    };
                    let mode = match crate::config::AuthMode::parse(mode) {
                        Some(mode) => mode,
                        None => {
                            state.notice = Some(format!("usage: /{}", auth_usage()));
                            return;
                        }
                    };
                    apply_auth_mode(state, provider, mode);
                }
                (Some(provider), None) => match ProviderId::parse(provider) {
                    Some(parsed) => {
                        let selected = match resolved.for_provider(parsed).mode {
                            crate::config::AuthMode::Api => 1,
                            crate::config::AuthMode::Subscription => 0,
                        };
                        state.overlay = Overlay::AuthProviderPicker {
                            provider: parsed,
                            selected,
                        };
                    }
                    None => state.notice = Some("unknown provider".into()),
                },
            }
        }
        "/new" => {
            let title = if args.is_empty() {
                "New thread".to_string()
            } else {
                args.join(" ")
            };
            state.thread = {
                let guard = store.lock().unwrap();
                guard.draft_thread(NewThread {
                    title,
                    cwd: state.thread.cwd.clone(),
                    current_provider: state.thread.current_provider,
                    current_model: None,
                })
            };
            state.thread.session_mode = crate::config::get_default_session_mode(&state.home);
            state.thread.permission_mode = state.permission_mode;
            state.history.clear();
            state.queued_messages.clear();
            state.thread.reasoning_effort = None;
            state.goal = None;
            state.goal_paused = false;
            state.thread.goal = None;
            state.thread.goal_paused = false;
            state.branch_label = None;
            state.diff_output = None;
            state.scroll_offset = 0;
            state.notice = Some("new thread, unsaved until you send a message".into());
        }
        "/fork" => {
            let exists = match store.lock().unwrap().get_thread(&state.thread.id) {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(error) => {
                    state.notice = Some(format!("cannot inspect thread: {error}"));
                    return;
                }
            };
            if !exists {
                state.notice = Some(
                    "nothing to fork yet; send a message first, or use /worktree for a fresh isolated checkout".into(),
                );
                return;
            }
            let mut title_args = args.clone();
            let through_turn = if title_args.first().map(String::as_str) == Some("--turn") {
                let Some(turn) = title_args
                    .get(1)
                    .and_then(|value| value.parse::<i64>().ok())
                else {
                    state.notice = Some("usage: /fork [--turn N] [title]".into());
                    return;
                };
                title_args.drain(..2);
                Some(turn)
            } else {
                None
            };
            if through_turn.is_none() {
                let latest_phase = store
                    .lock()
                    .unwrap()
                    .list_turn_records(&state.thread.id)
                    .unwrap_or_default()
                    .into_iter()
                    .last()
                    .map(|turn| turn.phase);
                if latest_phase
                    .map(|phase| !phase.is_terminal())
                    .unwrap_or(false)
                {
                    state.notice = Some("cannot fork while a turn is open".into());
                    return;
                }
            }
            let title = if title_args.is_empty() {
                match through_turn {
                    Some(turn) => format!("{} (fork at turn {turn})", state.thread.title),
                    None => format!("{} (fork)", state.thread.title),
                }
            } else {
                title_args.join(" ")
            };
            let source_title = state.thread.title.clone();
            let result = store.lock().unwrap().fork_thread_through_turn(
                &state.thread.id,
                &title,
                through_turn,
            );
            match result {
                Ok(thread) => {
                    load_thread_state(state, store, thread);
                    state.notice = Some(match through_turn {
                        Some(turn) => format!(
                            "forked {source_title} through turn {turn}; both threads share this working tree"
                        ),
                        None => format!(
                            "forked {source_title}; both threads share this working tree"
                        ),
                    });
                }
                Err(error) => state.notice = Some(format!("cannot fork: {error}")),
            }
        }
        "/task" => match args.first() {
            None => open_issue_picker(state),
            Some(argument) => match argument.parse::<u64>() {
                Ok(number) => start_issue_task(state, store, number),
                Err(_) => {
                    state.notice = Some(format!(
                        "usage: /task [issue number]; {argument:?} is not an issue number"
                    ));
                }
            },
        },
        "/worktree" => {
            if state.running {
                state.notice =
                    Some("wait for the current turn to finish before creating a worktree".into());
                return;
            }
            let source_id = state.thread.id.clone();
            let source_title = state.thread.title.clone();
            let source_cwd = state.thread.cwd.clone();
            let source_provider = state.thread.current_provider;
            let source_session_mode = state.thread.session_mode;
            let repo_root = match crate::worktree::repo_root(std::path::Path::new(&source_cwd)) {
                Ok(root) => root,
                Err(error) => {
                    state.notice = Some(format!("/worktree needs a git repository: {error}"));
                    return;
                }
            };
            if crate::worktree::is_dirty(&repo_root).unwrap_or(false) {
                state.notice = Some(
                    "source checkout has uncommitted changes; commit or stash before /worktree, or use /fork to stay in this checkout".into(),
                );
                return;
            }
            let persisted = {
                let guard = store.lock().unwrap();
                ensure_persisted(&guard, &mut state.thread)
            };
            if let Err(error) = persisted {
                state.notice = Some(format!("cannot prepare worktree fork: {error}"));
                return;
            }
            let title = if args.is_empty() {
                format!("{source_title} (worktree)")
            } else {
                args.join(" ")
            };
            let run_id = uuid::Uuid::new_v4().to_string();
            let short_thread = source_id[..8.min(source_id.len())].to_string();
            let worktree = match crate::worktree::create(
                &state.home,
                &repo_root,
                &run_id,
                &format!("thread-{short_thread}"),
            ) {
                Ok(worktree) => worktree,
                Err(error) => {
                    state.notice = Some(format!("cannot create worktree: {error}"));
                    return;
                }
            };
            let fork = {
                let guard = store.lock().unwrap();
                guard.fork_thread(&source_id, &title)
            };
            let fork = match fork {
                Ok(fork) => fork,
                Err(error) => {
                    let _ = crate::worktree::remove(&worktree);
                    state.notice = Some(format!("cannot fork into worktree: {error}"));
                    return;
                }
            };
            let worktree_path = worktree.path.to_string_lossy().to_string();
            let switched = {
                let guard = store.lock().unwrap();
                guard
                    .set_thread_cwd(&fork.id, &worktree_path)
                    .and_then(|()| guard.set_thread_session_mode(&fork.id, SessionMode::Single))
            };
            if let Err(error) = switched {
                let _ = crate::worktree::remove(&worktree);
                state.notice = Some(format!("cannot attach worktree to fork: {error}"));
                return;
            }
            let resolved = resolve_config(&state.home, std::path::Path::new(&source_cwd));
            let model = state
                .thread
                .current_model
                .clone()
                .unwrap_or_else(|| resolved.for_provider(source_provider).model.clone());
            let plan = orchestrate::Plan {
                summary: Some(format!("thread worktree from {short_thread}")),
                role_defaults_applied: false,
                tasks: vec![orchestrate::PlanTask {
                    title: "thread worktree".to_string(),
                    provider: source_provider.as_str().to_string(),
                    model: None,
                    effort: None,
                    prompt: title.clone(),
                }],
            };
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let task_id = uuid::Uuid::new_v4().to_string();
            let record = {
                let guard = store.lock().unwrap();
                serde_json::to_string(&plan)
                    .map_err(anyhow::Error::from)
                    .and_then(|plan_json| {
                        guard.create_orchestration_run(
                            &run_id,
                            &title,
                            source_provider,
                            &model,
                            Some("thread worktree"),
                            &plan_json,
                            false,
                        )
                    })
                    .and_then(|()| {
                        guard.add_orchestration_task(
                            &task_id,
                            &run_id,
                            1,
                            "thread worktree",
                            source_provider,
                            &model,
                            &title,
                            Some(worktree_path.as_str()),
                            Some(&worktree.branch),
                            None,
                            Some(fork.id.as_str()),
                            "completed",
                            None,
                            None,
                            &now,
                            Some(&now),
                            None,
                            None,
                            None,
                        )
                    })
                    .and_then(|()| guard.finish_orchestration_run(&run_id, "completed"))
            };
            if let Err(error) = record {
                let _ = store.lock().unwrap().set_thread_cwd(&fork.id, &source_cwd);
                let _ = store
                    .lock()
                    .unwrap()
                    .set_thread_session_mode(&fork.id, source_session_mode);
                let _ = crate::worktree::remove(&worktree);
                state.notice = Some(format!("cannot record worktree run: {error}"));
                return;
            }
            let short_run = run_id[..8.min(run_id.len())].to_string();
            let short_fork = fork.id[..8.min(fork.id.len())].to_string();
            {
                let guard = store.lock().unwrap();
                let _ = guard.add_message(
                    &source_id,
                    0,
                    "orchestration",
                    None,
                    None,
                    &format!(
                        "worktree fork {short_fork} · run {short_run} · branch {}",
                        worktree.branch
                    ),
                );
                let _ = guard.add_message(
                    &fork.id,
                    0,
                    "orchestration",
                    None,
                    None,
                    &format!("worktree · run {short_run} · next successful turn commits here"),
                );
            }
            let mut fork = fork;
            fork.cwd = worktree_path;
            fork.session_mode = SessionMode::Single;
            load_thread_state(state, store, fork);
            state.prompt_history = store
                .lock()
                .unwrap()
                .list_prompt_history(&state.thread.cwd)
                .unwrap_or_default();
            state.prompt_history_index = None;
            state.custom_commands = discover_custom_commands(&state.thread.cwd);
            state.overlay = Overlay::None;
            state.multi = None;
            state.review = None;
            state.orchestration_report = None;
            state.input.clear();
            state.input_cursor = 0;
            state.notice = Some(format!(
                "worktree fork {short_fork} · run {short_run} · next turn commits here"
            ));
        }
        "/threads" => {
            let threads = project_thread_choices(state, store);
            if threads.is_empty() {
                state.notice = Some("no threads in this directory".into());
            } else {
                state.overlay = Overlay::ThreadPicker {
                    selected: 0,
                    threads,
                    action: ThreadPickerAction::Open,
                };
            }
        }
        "/pin" => {
            if args.first().is_some_and(|arg| arg == "move") {
                if args.len() < 3 {
                    state.notice = Some("use /pin move <id> up or down".into());
                } else {
                    move_pinned_thread(state, store, &args[1], &args[2]);
                }
            } else if let Some(prefix) = args.first() {
                toggle_thread_pin_by_id(state, store, prefix);
            } else {
                let threads = project_thread_choices(state, store);
                if threads.is_empty() {
                    state.notice = Some("no threads in this directory".into());
                } else {
                    state.overlay = Overlay::ThreadPicker {
                        selected: 0,
                        threads,
                        action: ThreadPickerAction::Pin,
                    };
                }
            }
        }
        "/inbox" => {
            let items = {
                let guard = store.lock().unwrap();
                inbox::items(&guard).unwrap_or_default()
            };
            if items.is_empty() {
                state.notice =
                    Some("inbox empty · no failed, unverified, needs-input, or queued work".into());
            } else {
                state.overlay = Overlay::InboxPicker { selected: 0, items };
            }
        }
        "/open" => {
            if let Some(prefix) = args.first() {
                let found = {
                    let guard = store.lock().unwrap();
                    guard
                        .list_threads(None)
                        .unwrap_or_default()
                        .into_iter()
                        .find(|thread| thread.id.starts_with(prefix.as_str()))
                };
                match found {
                    Some(thread) => {
                        state.thread = thread.clone();
                        let guard = store.lock().unwrap();
                        state.history = guard.list_messages(&thread.id).unwrap_or_default();
                        state.queued_messages =
                            guard.list_queued_messages(&thread.id).unwrap_or_default();
                        state.branch_label = git_branch_label(std::path::Path::new(&thread.cwd));
                        state.diff_output = None;
                        state.scroll_offset = 0;
                        state.notice = Some(format!("opened {}", thread.title));
                    }
                    None => state.notice = Some(format!("no thread matches \"{prefix}\"")),
                }
            } else {
                let threads = all_thread_choices(store);
                if threads.is_empty() {
                    state.notice = Some("no threads".into());
                } else {
                    state.overlay = Overlay::ThreadPicker {
                        selected: 0,
                        threads,
                        action: ThreadPickerAction::Open,
                    };
                }
            }
        }
        "/files" => {
            let mut include_ignored = false;
            let mut terms = Vec::new();
            for arg in &args {
                match arg.as_str() {
                    "--ignored" => include_ignored = true,
                    flag if flag.starts_with("--") => {
                        state.overlay = Overlay::None;
                        let flag = crate::sanitize::sanitize_terminal_text(flag);
                        state.notice = Some(format!(
                            "files: unknown flag {flag} · /files [--ignored] [query] [:<line>]"
                        ));
                        return;
                    }
                    _ => terms.push(arg.clone()),
                }
            }
            let (base_query, line) = split_line_target(&terms.join(" "));
            let request = state.files_picker_request + 1;
            state.files_picker_request = request;
            state.files_picker_include_ignored = include_ignored;
            let project = crate::files::recent_project_key(&state.thread.cwd);
            let recent = store
                .lock()
                .unwrap()
                .list_recent_files(&project, crate::store::RECENT_FILE_LIMIT)
                .unwrap_or_default();
            state.overlay = Overlay::FilesPicker {
                selected: 0,
                query: String::new(),
                entries: Vec::new(),
                filtered: Vec::new(),
                base_query: base_query.clone(),
                line,
                command_line: line,
                recent: recent.clone(),
                truncated: false,
                loading: true,
                request,
            };
            let cwd = state.thread.cwd.clone();
            let sender = state.files_picker_sender.clone();
            std::thread::spawn(move || {
                let options = crate::files::FileOptions {
                    query: (!base_query.is_empty()).then_some(base_query.as_str()),
                    limit: FILES_PICKER_LIMIT,
                    include_ignored,
                    recent: &recent,
                };
                let result = crate::files::list_files(std::path::Path::new(&cwd), options)
                    .map_err(|error| error.to_string());
                let _ = sender.send(FilesPickerEvent::Loaded {
                    request,
                    base_query,
                    result,
                });
            });
        }
        "/grep" => {
            let mut case_sensitive = false;
            let mut word = false;
            let mut regex = false;
            let mut terms = Vec::new();
            for arg in &args {
                match arg.as_str() {
                    "--case" | "--case-sensitive" => case_sensitive = true,
                    "--word" => word = true,
                    "--regex" => regex = true,
                    flag if flag.starts_with("--") => {
                        state.overlay = Overlay::None;
                        let flag = crate::sanitize::sanitize_terminal_text(flag);
                        state.notice = Some(format!(
                            "grep: unknown flag {flag} · /grep [--case|--case-sensitive] [--word] [--regex] <query>"
                        ));
                        return;
                    }
                    _ => terms.push(arg.clone()),
                }
            }
            let base_query = terms.join(" ").trim().to_string();
            if base_query.is_empty() {
                state.overlay = Overlay::None;
                state.notice = Some(
                    "grep: /grep [--case|--case-sensitive] [--word] [--regex] <query>".to_string(),
                );
                return;
            }
            let request = state.grep_picker_request + 1;
            state.grep_picker_request = request;
            state.overlay = Overlay::GrepPicker {
                selected: 0,
                query: String::new(),
                matches: Vec::new(),
                filtered: Vec::new(),
                base_query: base_query.clone(),
                case_sensitive,
                word,
                regex,
                truncated: false,
                loading: true,
                request,
            };
            let cwd = state.thread.cwd.clone();
            let sender = state.grep_picker_sender.clone();
            std::thread::spawn(move || {
                let result = crate::grep::search(
                    std::path::Path::new(&cwd),
                    crate::grep::ContentOptions {
                        query: &base_query,
                        limit: GREP_PICKER_LIMIT,
                        case_sensitive,
                        word,
                        regex,
                    },
                )
                .map_err(|error| error.to_string());
                let _ = sender.send(GrepPickerEvent::Loaded {
                    request,
                    base_query,
                    case_sensitive,
                    word,
                    regex,
                    result,
                });
            });
        }
        "/usage" => {
            let lines = {
                let guard = store.lock().unwrap();
                let rows = guard.list_usage(Some(&state.thread.id)).unwrap_or_default();
                if rows.is_empty() {
                    None
                } else {
                    Some(format_usage_line(&sum_usage(&rows)))
                }
            };
            state.notice = Some(lines.unwrap_or_else(|| "no usage yet".into()));
        }
        "/checkpoints" => {
            let checkpoints: Vec<(i64, String)> = {
                let guard = store.lock().unwrap();
                guard
                    .list_checkpoints(&state.thread.id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|checkpoint| (checkpoint.turn, checkpoint.git_ref))
                    .collect()
            };
            if checkpoints.is_empty() {
                state.notice = Some("no checkpoints yet".into());
            } else {
                state.overlay = Overlay::CheckpointPicker {
                    selected: checkpoints.len().saturating_sub(1),
                    checkpoints,
                };
            }
        }
        "/review" => {
            let requested = args.first().and_then(|turn| turn.parse::<i64>().ok());
            let message = match requested {
                Some(turn) => state
                    .history
                    .iter()
                    .rev()
                    .find(|message| message.role == "diff" && message.turn == turn),
                None => state
                    .history
                    .iter()
                    .rev()
                    .find(|message| message.role == "diff"),
            };
            match message {
                Some(message) => {
                    let rows = diff_render::review_rows(&message.text);
                    let changed_count = rows.iter().filter(|row| row.added || row.removed).count();
                    if changed_count == 0 {
                        state.notice = Some("this turn has no changed lines to review".into());
                    } else {
                        let fingerprint = diff_render::fingerprint(&message.text);
                        let saved = store.lock().unwrap().list_unsent_review_notes(
                            &state.thread.id,
                            message.turn,
                            &fingerprint,
                        );
                        let (notes, load_error) = match saved {
                            Ok(rows) => (
                                rows.into_iter()
                                    .map(|note| ReviewNote {
                                        id: note.id,
                                        path: note.path,
                                        line: note.line,
                                        added: note.added,
                                        body: note.body,
                                    })
                                    .collect(),
                                None,
                            ),
                            Err(error) => (Vec::new(), Some(error)),
                        };
                        let selected = rows
                            .iter()
                            .position(|row| row.added || row.removed)
                            .unwrap_or(0);
                        state.review = Some(ReviewState {
                            turn: message.turn,
                            fingerprint,
                            rows,
                            selected,
                            notes,
                            note_input: None,
                        });
                        state.notice =
                            load_error.map(|error| format!("cannot restore review notes: {error}"));
                    }
                }
                None => {
                    state.notice =
                        Some("no turn diff yet; run a turn or use /review <turn>".into());
                }
            }
        }
        "/diff" => {
            if args.is_empty() {
                let checkpoints: Vec<(i64, String)> = {
                    let guard = store.lock().unwrap();
                    guard
                        .list_checkpoints(&state.thread.id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|checkpoint| (checkpoint.turn, checkpoint.git_ref))
                        .collect()
                };
                if checkpoints.is_empty() {
                    state.notice = Some("no checkpoints yet".into());
                } else {
                    state.overlay = Overlay::CheckpointPicker {
                        selected: checkpoints.len().saturating_sub(1),
                        checkpoints,
                    };
                }
                return;
            }
            let result = (|| -> anyhow::Result<String> {
                let guard = store.lock().unwrap();
                let checkpoints = guard.list_checkpoints(&state.thread.id)?;
                if checkpoints.is_empty() {
                    anyhow::bail!("no checkpoints yet");
                }
                let turn = args
                    .first()
                    .and_then(|turn| turn.parse::<i64>().ok())
                    .or_else(|| checkpoints.last().map(|checkpoint| checkpoint.turn));
                let checkpoint = turn
                    .and_then(|turn| {
                        checkpoints
                            .into_iter()
                            .find(|checkpoint| checkpoint.turn == turn)
                    })
                    .ok_or_else(|| anyhow::anyhow!("checkpoint not found"))?;
                drop(guard);
                let diff = diff_checkpoint_against_worktree(
                    std::path::Path::new(&state.thread.cwd),
                    &checkpoint.git_ref,
                )?;
                Ok(diff)
            })();
            match result {
                Ok(diff) => {
                    let lines: Vec<&str> = diff.lines().take(200).collect();
                    let mut text = lines.join("\n");
                    if diff.lines().count() > 200 {
                        text.push_str("\n[...truncated]");
                    }
                    state.diff_output = Some(text);
                }
                Err(error) => state.notice = Some(format!("{error}")),
            }
        }
        "/rewind" => {
            let native = args.iter().any(|arg| arg == "--native");
            let has_user_messages = state.history.iter().any(|message| message.role == "user");
            if has_user_messages {
                state.overlay = Overlay::RewindPicker {
                    selected: 0,
                    native,
                };
            } else {
                state.notice = Some("nothing to rewind to yet".into());
            }
        }
        "/retry" => {
            match retry_blocked_reason(state, store) {
                Ok(Some(reason)) | Err(reason) => {
                    state.notice = Some(reason);
                    return;
                }
                Ok(None) => {}
            }
            let choices = match retry_choices(state, store) {
                Ok(choices) => choices,
                Err(error) => {
                    state.notice = Some(error);
                    return;
                }
            };
            if let Some(value) = args.first() {
                if args.len() > 1 {
                    state.notice = Some("usage: /retry <turn>".into());
                    return;
                }
                let Ok(turn) = value.parse::<i64>() else {
                    state.notice = Some("usage: /retry <turn>".into());
                    return;
                };
                match choices.iter().position(|choice| choice.turn == turn) {
                    Some(selected) => {
                        state.overlay = Overlay::RetryPicker { selected, choices };
                    }
                    None => {
                        state.notice = Some(retry_turn_state_notice(store, &state.thread.id, turn));
                    }
                }
            } else if choices.is_empty() {
                state.notice = Some("retry: no failed or unverified turns".into());
            } else {
                state.overlay = Overlay::RetryPicker {
                    selected: 0,
                    choices,
                };
            }
        }
        other => {
            if let Some((_, template)) =
                state.custom_commands.iter().find(|(name, _)| name == other)
            {
                let expanded = template
                    .replace("{{args}}", &args.join(" "))
                    .replace("{{cwd}}", &state.thread.cwd);
                submit(state, store, engine_command_sender, expanded);
            } else {
                state.notice = Some(format!("unknown command {other}. Try /help."));
            }
        }
    }
}

fn draw_activity(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, view: &ActivityView) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.accent));
    let inner = block.inner(area);
    let width = inner.width.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "activity · {} · {} turns · ↑↓ select · enter expand · y copy · d review · esc close",
            state.thread.title,
            view.rows.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    if view.expanded {
        if let Some(row) = view.rows.get(view.selected) {
            lines.push(Line::styled(
                format!(
                    "turn {} · {} · {} · {}",
                    row.turn,
                    row.provider.as_str(),
                    row.model.as_deref().unwrap_or("harness default"),
                    row.phase
                ),
                Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD),
            ));
            lines.push(Line::styled(
                format!(
                    "source: {} · started {} · ended {}",
                    row.source,
                    row.started_at.as_deref().unwrap_or("?"),
                    row.ended_at.as_deref().unwrap_or("open")
                ),
                Style::default().fg(COLORS.muted),
            ));
            if row.phase == "running" {
                lines.push(Line::styled(
                    "details are recorded when the turn ends; live rows are in the transcript",
                    Style::default().fg(COLORS.warning),
                ));
            }
            if row.phase == "imported" {
                lines.push(Line::styled(
                    "imported conversation; no native tool records",
                    Style::default().fg(COLORS.muted),
                ));
            }
            lines.push(Line::styled(
                "tool calls",
                Style::default().fg(COLORS.muted),
            ));
            if row.tool_calls.is_empty() {
                lines.push(Line::styled("  none", Style::default().fg(COLORS.muted)));
            } else {
                let room = inner.height.saturating_sub(8) as usize;
                for call in row.tool_calls.iter().take(room.max(1)) {
                    lines.push(Line::styled(
                        truncate_chars(&format!("  {}", call.text), width),
                        Style::default().fg(COLORS.text),
                    ));
                }
                if row.tool_calls.len() > room.max(1) {
                    lines.push(Line::styled(
                        format!("  ... {} more", row.tool_calls.len() - room.max(1)),
                        Style::default().fg(COLORS.muted),
                    ));
                }
            }
            lines.push(Line::styled(
                if row.has_diff {
                    format!("diff: 1 · /review {} · press d", row.turn)
                } else {
                    "diff: none".to_string()
                },
                Style::default().fg(COLORS.secondary),
            ));
            lines.push(Line::styled(
                crate::activity::summary(row),
                Style::default().fg(COLORS.muted),
            ));
        }
    } else {
        let visible = inner.height.saturating_sub(1) as usize;
        let visible = visible.max(1);
        let selected = view.selected.min(view.rows.len().saturating_sub(1));
        let start = if view.rows.len() <= visible {
            0
        } else {
            selected
                .saturating_sub(visible / 2)
                .min(view.rows.len() - visible)
        };
        for (index, row) in view.rows.iter().enumerate().skip(start).take(visible) {
            let marker = if index == selected { "›" } else { " " };
            let text = format!("{marker} {}", crate::activity::summary(row));
            let style = if index == selected {
                Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(COLORS.text)
            };
            lines.push(Line::styled(truncate_chars(&text, width), style));
        }
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_review(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, review: &ReviewState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.accent));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::styled(
        format!(
            "review turn {} · {} changed lines · ↑↓ move · [ ] file · n note · y copy · ctrl+y copy note · d delete · s send · esc close",
            review.turn,
            review.rows.iter().filter(|row| row.added || row.removed).count()
        ),
        Style::default().fg(COLORS.muted),
    ));

    let footer_rows = 1u16;
    let available = inner.height.saturating_sub(1 + footer_rows) as usize;
    let start = if available == 0 || review.rows.len() <= available {
        0
    } else {
        review
            .selected
            .saturating_sub(available / 2)
            .min(review.rows.len() - available)
    };
    let end = (start + available).min(review.rows.len());

    for index in start..end {
        let row = &review.rows[index];
        let selected = index == review.selected;
        let noted = (row.added || row.removed)
            && review.notes.iter().any(|note| {
                note.path == row.path && note.line == row.line_number && note.added == row.added
            });
        let path_label = format!("{}:{}", row.path, row.line_number);
        let max_path = (inner.width as usize).saturating_sub(12).max(12);
        let path_label = if path_label.chars().count() > max_path {
            let tail: String = path_label
                .chars()
                .rev()
                .take(max_path.saturating_sub(1))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("…{tail}")
        } else {
            path_label
        };
        let marker = if selected { "›" } else { " " };
        let note_marker = if noted { "•" } else { " " };
        let (sign, row_color) = if row.added {
            ("+", COLORS.success)
        } else if row.removed {
            ("-", COLORS.error)
        } else {
            (" ", COLORS.muted)
        };
        let used = path_label.chars().count() + 4;
        let text_width = (inner.width as usize).saturating_sub(used).max(1);
        let text: String = row.text.chars().take(text_width).collect();
        let mut style = Style::default().fg(row_color);
        if selected {
            style = style.bg(COLORS.user_bg).add_modifier(Modifier::BOLD);
        }
        let prefix_style = if selected {
            Style::default().fg(COLORS.accent).bg(COLORS.user_bg)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker}{note_marker} "), prefix_style),
            Span::styled(path_label, prefix_style),
            Span::styled(format!(" {sign} "), style),
            Span::styled(text, style),
        ]));
    }

    if let Some(input) = review.note_input.as_ref() {
        let row = review.rows.get(review.selected);
        let target = row
            .map(|row| format!("{}:{}", row.path, row.line_number))
            .unwrap_or_else(|| "no line".into());
        lines.push(Line::from(vec![
            Span::styled(
                format!("note {target} › "),
                Style::default().fg(COLORS.accent),
            ),
            Span::styled(input.clone(), Style::default().fg(COLORS.text)),
            Span::styled("█", Style::default().fg(COLORS.accent)),
        ]));
    } else {
        lines.push(Line::styled(
            format!(
                "notes: {} · {}",
                review.notes.len(),
                if review.notes.is_empty() {
                    "press n on a changed line to add one"
                } else {
                    "press s to send them to the agent"
                }
            ),
            Style::default().fg(COLORS.muted),
        ));
    }

    let _ = state;
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_multi(frame: &mut ratatui::Frame, area: Rect, multi: &MultiView) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.accent));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = inner.width as usize;
    let prompt: String = multi
        .prompt
        .chars()
        .take(width.saturating_sub(14))
        .collect();
    let mut lines: Vec<Line> = vec![
        Line::styled(
            format!("multi · {} provider(s) · {prompt}", multi.children.len()),
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            "↑↓ select · enter opens the thread · esc closes this view",
            Style::default().fg(COLORS.muted),
        ),
    ];
    for (index, child) in multi.children.iter().enumerate() {
        let selected = index == multi.selected;
        let (marker, status_style) = match child.status {
            MultiStatus::Queued => ("·", Style::default().fg(COLORS.muted)),
            MultiStatus::Running => ("◐", Style::default().fg(COLORS.accent)),
            MultiStatus::Done => ("✓", Style::default().fg(COLORS.success)),
            MultiStatus::Failed => ("✗", Style::default().fg(COLORS.error)),
        };
        let preview = child
            .error
            .as_deref()
            .or_else(|| child.reply.lines().find(|line| !line.trim().is_empty()))
            .unwrap_or(match child.status {
                MultiStatus::Queued => "queued behind another turn",
                MultiStatus::Running => "waiting...",
                _ => "no reply",
            });
        let provider = child.provider.as_str();
        let used = provider.chars().count() + 8;
        let preview: String = preview.chars().take(width.saturating_sub(used)).collect();
        let pointer = if selected { "›" } else { " " };
        let text_style = if selected {
            Style::default().fg(COLORS.text).bg(COLORS.user_bg)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{pointer} {marker} "), status_style),
            Span::styled(format!("{provider:<7} "), text_style),
            Span::styled(preview, text_style),
        ]));
    }
    let visible = inner.height.saturating_sub(2) as usize;
    if lines.len() > visible {
        lines.truncate(visible.max(1));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

fn draw_orchestration_report(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    report: &RunReport,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.accent));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = inner.width as usize;
    let short_run = &report.run_id[..8.min(report.run_id.len())];
    let status_color = match report.status.as_str() {
        "completed" => COLORS.success,
        "failed" => COLORS.error,
        _ => COLORS.warning,
    };
    let header_lines = vec![
        Line::from(vec![
            Span::styled(
                format!("orchestration {short_run} "),
                Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                report.status.clone(),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {} worker(s)", report.tasks.len()),
                Style::default().fg(COLORS.muted),
            ),
            if report.archived_at.is_some() {
                Span::styled(" · archived", Style::default().fg(COLORS.warning))
            } else {
                Span::raw("")
            },
        ]),
        if state.orchestration_confirm_integrate {
            Line::styled(
                format!(
                    "merge worker branches into {}? enter confirms · esc cancels",
                    report
                        .repo_root
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "the source checkout".to_string())
                ),
                Style::default()
                    .fg(COLORS.warning)
                    .add_modifier(Modifier::BOLD),
            )
        } else if state.orchestration_confirm_ship {
            Line::styled(
                format!(
                    "push worker branches and open PRs from {}? enter confirms · esc cancels",
                    report
                        .repo_root
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "the source checkout".to_string())
                ),
                Style::default()
                    .fg(COLORS.warning)
                    .add_modifier(Modifier::BOLD),
            )
        } else if state.orchestration_integrating {
            Line::styled(
                "integrating worker branches...",
                Style::default()
                    .fg(COLORS.secondary)
                    .add_modifier(Modifier::BOLD),
            )
        } else if state.orchestration_shipping {
            Line::styled(
                "pushing worker branches and opening PRs...",
                Style::default()
                    .fg(COLORS.secondary)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Line::styled(
                "↑↓ select · enter open · r review · i merge · p PRs · a archive · PgUp/PgDn scroll · esc closes",
                Style::default().fg(COLORS.muted),
            )
        },
    ];

    let mut lines: Vec<Line> = Vec::new();
    let mut task_starts: Vec<usize> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("goal: ", Style::default().fg(COLORS.muted)),
        Span::styled(
            truncate_chars(&report.goal, width.saturating_sub(6)),
            Style::default().fg(COLORS.text),
        ),
    ]));
    lines.push(Line::styled(
        truncate_chars(
            &format!(
                "coordinator: {}/{}",
                report.coordinator_provider, report.coordinator_model
            ),
            width,
        ),
        Style::default().fg(COLORS.muted),
    ));
    let source = report
        .repo_root
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "not a git repository".to_string());
    let dirty = if report.dirty_source {
        " (dirty; workers received a source snapshot)"
    } else {
        ""
    };
    lines.push(Line::styled(
        truncate_chars(&format!("source: {source}{dirty}"), width),
        Style::default().fg(COLORS.muted),
    ));
    if let Some(summary) = &report.summary {
        lines.push(Line::styled(
            truncate_chars(&format!("plan: {summary}"), width),
            Style::default().fg(COLORS.secondary),
        ));
    }
    for (index, task) in report.tasks.iter().enumerate() {
        task_starts.push(lines.len());
        let blocked_review = matches!(
            task.review_status.as_deref(),
            Some("request_changes") | Some("failed")
        );
        let (marker, status_color) = match task.status.as_str() {
            "completed" if blocked_review => ("!", COLORS.warning),
            "completed" => ("✓", COLORS.success),
            "needs_input" => ("?", COLORS.warning),
            "cancelled" => ("⊘", COLORS.warning),
            "failed" => ("✗", COLORS.error),
            "running" => ("◐", COLORS.accent),
            _ => ("·", COLORS.muted),
        };
        let selected = index == state.orchestration_selected;
        let row_style = if selected {
            Style::default().fg(COLORS.text).bg(COLORS.user_bg)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let pointer = if selected { "›" } else { " " };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{pointer} {marker} "),
                Style::default().fg(status_color).bg(if selected {
                    COLORS.user_bg
                } else {
                    Color::Reset
                }),
            ),
            Span::styled(
                truncate_chars(
                    &format!(
                        "[{}] {} · {}/{}{} · {}",
                        index + 1,
                        task.title,
                        task.provider,
                        task.model,
                        task.effort
                            .as_deref()
                            .map(|effort| format!("@{effort}"))
                            .unwrap_or_default(),
                        task.status
                    ),
                    width.saturating_sub(4),
                ),
                row_style.add_modifier(Modifier::BOLD),
            ),
        ]));
        if let Some(worktree) = &task.worktree {
            lines.push(Line::styled(
                truncate_chars(
                    &format!(
                        "    worktree: {} ({})",
                        worktree.path.display(),
                        worktree.branch
                    ),
                    width,
                ),
                Style::default().fg(COLORS.muted),
            ));
        }
        if let Some(commit) = &task.commit {
            lines.push(Line::styled(
                format!("    commit: {}", &commit[..8.min(commit.len())]),
                Style::default().fg(COLORS.success),
            ));
        }
        if let Some(pr_url) = &task.pr_url {
            lines.push(Line::styled(
                truncate_chars(&format!("    pr: {pr_url}"), width),
                Style::default().fg(COLORS.accent),
            ));
        }
        if let Some(thread_id) = &task.thread_id {
            lines.push(Line::styled(
                format!("    thread: {}", &thread_id[..8.min(thread_id.len())]),
                Style::default().fg(COLORS.muted),
            ));
        }
        if let Some(question) = task.text.as_deref().and_then(orchestrate::worker_question) {
            lines.push(Line::styled(
                truncate_chars(&format!("    question: {question}"), width),
                Style::default().fg(COLORS.warning),
            ));
        } else if let Some(text) = &task.text {
            for line in text.lines().filter(|line| !line.trim().is_empty()).take(2) {
                lines.push(Line::styled(
                    truncate_chars(&format!("    {line}"), width),
                    Style::default().fg(COLORS.text),
                ));
            }
        }
        if let Some(error) = &task.error {
            lines.push(Line::styled(
                truncate_chars(&format!("    error: {error}"), width),
                Style::default().fg(COLORS.error),
            ));
        }
        if let Some(review) = &task.review_status {
            let color = if matches!(review.as_str(), "request_changes" | "failed") {
                COLORS.warning
            } else {
                COLORS.muted
            };
            lines.push(Line::styled(
                truncate_chars(&format!("    review: {review}"), width),
                Style::default().fg(color),
            ));
            if let Some(text) = &task.review_text {
                for line in text.lines().filter(|line| !line.trim().is_empty()).take(2) {
                    lines.push(Line::styled(
                        truncate_chars(&format!("    {line}"), width),
                        Style::default().fg(COLORS.text),
                    ));
                }
            }
        }
        lines.push(Line::raw(""));
    }
    if report.tasks.is_empty() {
        lines.push(Line::styled(
            "no workers were planned",
            Style::default().fg(COLORS.muted),
        ));
    }
    if let Some(integrate) = &state.orchestration_integrate_report {
        lines.push(Line::from(vec![
            Span::styled("integration: ", Style::default().fg(COLORS.muted)),
            Span::styled(
                if integrate.conflict.is_some() {
                    "conflict"
                } else {
                    "done"
                },
                Style::default()
                    .fg(if integrate.conflict.is_some() {
                        COLORS.error
                    } else {
                        COLORS.success
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        for task in &integrate.merged {
            lines.push(Line::styled(
                truncate_chars(
                    &format!(
                        "  merged [{}] {} -> {}",
                        task.index,
                        task.title,
                        &task.merge_commit[..8.min(task.merge_commit.len())]
                    ),
                    width,
                ),
                Style::default().fg(COLORS.success),
            ));
        }
        for task in &integrate.skipped {
            lines.push(Line::styled(
                truncate_chars(
                    &format!(
                        "  skipped [{}] {} · {}",
                        task.index, task.title, task.reason
                    ),
                    width,
                ),
                Style::default().fg(COLORS.muted),
            ));
        }
        if let Some(conflict) = &integrate.conflict {
            lines.push(Line::styled(
                truncate_chars(
                    &format!(
                        "  conflict [{}] {} · {}",
                        conflict.index,
                        conflict.title,
                        conflict.files.join(", ")
                    ),
                    width,
                ),
                Style::default().fg(COLORS.error),
            ));
        }
    }

    if let Some(ship) = &state.orchestration_ship_report {
        lines.push(Line::from(vec![
            Span::styled("ship: ", Style::default().fg(COLORS.muted)),
            Span::styled(
                if !ship.failed.is_empty() {
                    if ship.opened.is_empty() {
                        "failed"
                    } else {
                        "partial"
                    }
                } else if ship.opened.is_empty() {
                    "skipped"
                } else {
                    "done"
                },
                Style::default()
                    .fg(if ship.failed.is_empty() {
                        COLORS.success
                    } else {
                        COLORS.error
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        for task in &ship.opened {
            lines.push(Line::styled(
                truncate_chars(
                    &format!(
                        "  opened [{}] {} -> {}",
                        task.index, task.title, task.pr_url
                    ),
                    width,
                ),
                Style::default().fg(COLORS.success),
            ));
        }
        for task in &ship.skipped {
            lines.push(Line::styled(
                truncate_chars(
                    &format!(
                        "  skipped [{}] {} · {}",
                        task.index, task.title, task.reason
                    ),
                    width,
                ),
                Style::default().fg(COLORS.muted),
            ));
        }
        for task in &ship.failed {
            lines.push(Line::styled(
                truncate_chars(
                    &format!("  failed [{}] {} · {}", task.index, task.title, task.reason),
                    width,
                ),
                Style::default().fg(COLORS.error),
            ));
        }
    }

    let header_height = header_lines.len() as u16;
    let header_area = Rect {
        height: header_height.min(inner.height),
        ..inner
    };
    frame.render_widget(Paragraph::new(header_lines), header_area);

    let body_height = inner.height.saturating_sub(header_height);
    if body_height == 0 {
        return;
    }
    let body_area = Rect {
        y: inner.y + header_height,
        height: body_height,
        ..inner
    };
    let visible = body_height as usize;
    let max_scroll = lines.len().saturating_sub(visible);
    let mut offset = state.orchestration_scroll.min(max_scroll);
    if let Some(start) = task_starts.get(state.orchestration_selected) {
        if *start < offset {
            offset = *start;
        } else if *start >= offset + visible {
            offset = start.saturating_sub(visible.saturating_sub(1));
        }
    }
    frame.render_widget(
        Paragraph::new(lines).scroll((offset.min(u16::MAX as usize) as u16, 0)),
        body_area,
    );
}

fn draw_floating_approval(frame: &mut ratatui::Frame, area: Rect, state: &TuiState) {
    let Some(approval) = state.approvals.last() else {
        return;
    };
    if area.height < 4 {
        return;
    }
    let approval_area = Rect {
        y: area.y + area.height.saturating_sub(4),
        height: 4,
        ..area
    };
    draw_approval(frame, approval_area, state, approval);
}

fn draw(frame: &mut ratatui::Frame, state: &TuiState, spinner_frame: usize) {
    let area = frame.area();
    if let Some(report) = &state.orchestration_report {
        hide_transcript_view(state);
        draw_orchestration_report(frame, area, state, report);
        draw_floating_approval(frame, area, state);
        return;
    }
    if let Some(multi) = &state.multi {
        draw_multi(frame, area, multi);
        draw_floating_approval(frame, area, state);
        return;
    }
    if let Some(review) = &state.review {
        hide_transcript_view(state);
        draw_review(frame, area, state, review);
        draw_floating_approval(frame, area, state);
        return;
    }
    if let Some(activity) = &state.activity {
        hide_transcript_view(state);
        draw_activity(frame, area, state, activity);
        draw_floating_approval(frame, area, state);
        return;
    }
    let suggestions = suggestions_for(state);
    let composer_rows = 4u16
        + state.visible_input_lines().saturating_sub(1) as u16
        + if composer_hint(state).is_some() { 1 } else { 0 }
        + if suggestions.is_empty() {
            0
        } else {
            (suggestions.len().min(6) + 2) as u16
        };
    let notice_rows = state
        .notice
        .as_ref()
        .map(|notice| wrapped_rows(notice, area.width as usize))
        .unwrap_or(0);
    let overlay_rows = if !state.approvals.is_empty() {
        4
    } else {
        match &state.overlay {
            Overlay::None => 0,
            Overlay::Help { .. } => HELP_VIEW_ROWS + 3,
            Overlay::RewindPicker { .. } => {
                state
                    .history
                    .iter()
                    .filter(|message| message.role == "user")
                    .count()
                    .min(8)
                    + 4
            }
            Overlay::RetryPicker { choices, .. } => choices.len().min(6) + 9,
            Overlay::CodeConfirm { .. } => 4,
            Overlay::SwitchPicker { .. } => PROVIDERS.len() + 4,
            Overlay::ModelPicker { models, filter, .. } => {
                model_filter_indices(models, filter).len().min(8) + 4
            }
            Overlay::SettingsPicker { categories, .. } => categories.len().min(5) + 5,
            Overlay::McpPicker { .. } => 8,
            Overlay::SkillsPicker { skills, .. } => skills.len().min(8) + 4,
            Overlay::MemoryPicker { listing, .. } => {
                let warning_lines =
                    listing.warnings.len().min(3) + usize::from(listing.warnings.len() > 3);
                listing.row_count().min(10) + 6 + warning_lines
            }
            Overlay::GitPicker {
                status, blocked, ..
            } => {
                12 + usize::from(blocked.is_some())
                    + usize::from(status.operation.is_some())
                    + usize::from(status.conflicts)
            }
            Overlay::GitStatus { status, .. } => {
                let warnings =
                    usize::from(status.operation.is_some()) + usize::from(status.conflicts);
                status.display_changes().len().min(12) + 5 + warnings
            }
            Overlay::GitConfirm { plan, .. } => plan.files.len().min(12) + 8,
            Overlay::GitPushPicker { targets, .. } => targets.len().min(8) + 4,
            Overlay::GitPushConfirm { .. } => 8,
            Overlay::GitChecks { report, .. } => report.checks.len().min(12) + 5,
            Overlay::GitPrConfirm { plan, .. } => plan.body.lines().count().min(10) + 7,
            Overlay::GitReviewPicker { .. } => 6,
            Overlay::GitMergePicker { .. } => 6,
            Overlay::GitMergeConfirm { .. } => 8,
            Overlay::GitReviewConfirm { plan, .. } => {
                plan.body
                    .as_deref()
                    .map(|body| body.lines().count().min(10))
                    .unwrap_or(0)
                    + 8
            }
            Overlay::RolesPicker { roles, .. } => roles.len() + 6,
            Overlay::CopyPicker { replies, .. } => replies.len().min(8) + 4,
            Overlay::RunPicker { runs, .. } => runs.len().min(8) + 4,
            Overlay::ModePicker { .. } => 7,
            Overlay::AuthProviderPicker { .. } => 5,
            Overlay::OrchestratePicker { .. } => 7,
            Overlay::GoalPicker { .. } => 7,
            Overlay::QueuePicker { .. } => state.queued_messages.len().min(8) + 5,
            Overlay::AuthPicker { .. } => {
                let wanted = PROVIDERS.len() * 2 + 3;
                let reserved = 3 + notice_rows + composer_rows as usize + 1;
                wanted.min((area.height as usize).saturating_sub(reserved).max(4))
            }
            Overlay::ThreadPicker { threads, .. } => threads.len().min(8) + 4,
            Overlay::InboxPicker { items, .. } => items.len().min(8) + 4,
            Overlay::GrepPicker {
                filtered, loading, ..
            } => {
                if *loading {
                    7
                } else {
                    filtered.len().min(8) + 5
                }
            }
            Overlay::FilesPicker {
                filtered, loading, ..
            } => {
                if *loading {
                    6 + usize::from(state.files_picker_include_ignored)
                } else {
                    filtered.len().min(8) + 5 + usize::from(state.files_picker_include_ignored)
                }
            }
            Overlay::IssuePicker {
                issues, loading, ..
            } => {
                if *loading {
                    7
                } else {
                    issues.len().min(10) + 5
                }
            }
            Overlay::CheckpointPicker { checkpoints, .. } => checkpoints.len().min(8) + 4,
            Overlay::DirtyConfirm { .. } => 5,
            Overlay::AgentsPicker { entries, .. } => entries.len().min(10) + 4,
            Overlay::CommandList { expanded, .. } => {
                state
                    .history
                    .iter()
                    .filter(|message| message.role == "tool")
                    .count()
                    .min(8)
                    + 4
                    + if *expanded { 4 } else { 0 }
            }
            Overlay::EffortPicker { .. } => 10,
            Overlay::OrchestrationPreview { preview } => preview.plan.tasks.len().min(8) * 2 + 8,
            Overlay::HandoffPreview { .. } => 14,
        }
    };
    let chunks = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(overlay_rows as u16),
        Constraint::Length(notice_rows as u16),
        Constraint::Length(composer_rows as u16),
        Constraint::Length(1),
    ])
    .split(area);

    draw_transcript(frame, state, chunks[0], spinner_frame);
    if let Some(approval) = state.approvals.last() {
        draw_approval(frame, chunks[1], state, approval);
    } else {
        match &state.overlay {
            Overlay::RewindPicker { selected, native } => {
                draw_rewind_picker(frame, chunks[1], state, *selected, *native)
            }
            Overlay::RetryPicker { selected, choices } => {
                draw_retry_picker(frame, chunks[1], state, choices, *selected)
            }
            Overlay::CodeConfirm { turn, .. } => draw_code_confirm(frame, chunks[1], *turn),
            Overlay::SwitchPicker { selected } => {
                draw_switch_picker(frame, chunks[1], state, *selected)
            }
            Overlay::ModelPicker {
                provider,
                models,
                selected,
                filter,
                ..
            } => draw_model_picker(
                frame, chunks[1], state, *provider, models, *selected, filter,
            ),
            Overlay::SettingsPicker {
                provider,
                categories,
                category_index,
                value_index,
            } => draw_settings_picker(
                frame,
                chunks[1],
                *provider,
                categories,
                *category_index,
                *value_index,
            ),
            Overlay::McpPicker { selected } => draw_mcp_picker(frame, chunks[1], *selected),
            Overlay::RolesPicker { selected, roles } => {
                draw_roles_picker(frame, chunks[1], roles, *selected)
            }
            Overlay::CopyPicker { selected, replies } => {
                draw_copy_picker(frame, chunks[1], replies, *selected)
            }
            Overlay::RunPicker { selected, runs } => {
                draw_run_picker(frame, chunks[1], runs, *selected)
            }
            Overlay::SkillsPicker { selected, skills } => {
                draw_skills_picker(frame, chunks[1], skills, *selected)
            }
            Overlay::MemoryPicker { selected, listing } => {
                draw_memory_picker(frame, chunks[1], listing, *selected)
            }
            Overlay::GitPicker {
                selected,
                status,
                blocked,
            } => draw_git_picker(frame, chunks[1], status, *selected, blocked.as_deref()),
            Overlay::GitStatus { status, scroll } => {
                draw_git_status(frame, chunks[1], status, *scroll)
            }
            Overlay::GitConfirm { plan, scroll } => {
                draw_git_confirm(frame, chunks[1], plan, *scroll)
            }
            Overlay::GitPushPicker { selected, targets } => {
                draw_git_push_picker(frame, chunks[1], targets, *selected)
            }
            Overlay::GitPushConfirm { plan } => draw_git_push_confirm(frame, chunks[1], plan),
            Overlay::GitChecks { report, scroll } => {
                draw_git_checks(frame, chunks[1], report, *scroll)
            }
            Overlay::GitPrConfirm { plan, scroll } => {
                draw_git_pr_confirm(frame, chunks[1], state, plan, *scroll)
            }
            Overlay::GitReviewPicker { selected } => {
                draw_git_review_picker(frame, chunks[1], *selected)
            }
            Overlay::GitReviewConfirm { plan, scroll } => {
                draw_git_review_confirm(frame, chunks[1], state, plan, *scroll)
            }
            Overlay::GitMergePicker { selected } => {
                draw_git_merge_picker(frame, chunks[1], *selected)
            }
            Overlay::GitMergeConfirm { plan } => draw_git_merge_confirm(frame, chunks[1], plan),
            Overlay::ModePicker { selected } => {
                draw_mode_picker(frame, chunks[1], state, *selected)
            }
            Overlay::AuthPicker { selected } => {
                draw_auth_picker(frame, chunks[1], state, *selected)
            }
            Overlay::AuthProviderPicker { provider, selected } => {
                draw_auth_provider_picker(frame, chunks[1], state, *provider, *selected)
            }
            Overlay::OrchestratePicker { selected } => {
                draw_orchestrate_picker(frame, chunks[1], state, *selected)
            }
            Overlay::GoalPicker { selected } => {
                draw_goal_picker(frame, chunks[1], state, *selected)
            }
            Overlay::QueuePicker {
                selected,
                clear_armed,
            } => draw_queue_picker(frame, chunks[1], state, *selected, *clear_armed),
            Overlay::ThreadPicker {
                selected,
                threads,
                action,
            } => draw_thread_picker(frame, chunks[1], threads, *selected, *action),
            Overlay::InboxPicker { selected, items } => {
                draw_inbox_picker(frame, chunks[1], items, *selected)
            }
            Overlay::GrepPicker {
                selected,
                query,
                matches,
                filtered,
                base_query,
                case_sensitive,
                word,
                regex,
                truncated,
                loading,
                ..
            } => draw_grep_picker(
                frame,
                chunks[1],
                GrepPickerView {
                    matches,
                    filtered,
                    selected: *selected,
                    query,
                    base_query,
                    case_sensitive: *case_sensitive,
                    word: *word,
                    regex: *regex,
                    truncated: *truncated,
                    loading: *loading,
                    spinner: spinner_frame,
                },
            ),
            Overlay::FilesPicker {
                selected,
                query,
                entries,
                filtered,
                base_query,
                line,
                truncated,
                loading,
                ..
            } => draw_files_picker(
                frame,
                chunks[1],
                FilesPickerView {
                    entries,
                    filtered,
                    selected: *selected,
                    query,
                    base_query,
                    line: *line,
                    include_ignored: state.files_picker_include_ignored,
                    truncated: *truncated,
                    loading: *loading,
                    spinner: spinner_frame,
                },
            ),
            Overlay::IssuePicker {
                selected,
                issues,
                repo,
                loading,
                error,
                ..
            } => draw_issue_picker(
                frame,
                chunks[1],
                *selected,
                issues,
                repo,
                *loading,
                error.as_deref(),
            ),
            Overlay::CheckpointPicker {
                selected,
                checkpoints,
            } => draw_checkpoint_picker(frame, chunks[1], checkpoints, *selected),
            Overlay::DirtyConfirm { .. } => draw_dirty_confirm(frame, chunks[1]),
            Overlay::CommandList {
                selected,
                expanded,
                turn,
            } => draw_command_list(frame, chunks[1], state, *selected, *expanded, *turn),
            Overlay::AgentsPicker { selected, entries } => {
                draw_agents_picker(frame, chunks[1], entries, *selected)
            }
            Overlay::EffortPicker { selected } => {
                draw_effort_picker(frame, chunks[1], state, *selected)
            }
            Overlay::OrchestrationPreview { preview } => {
                draw_orchestration_preview(frame, chunks[1], state, preview)
            }
            Overlay::HandoffPreview { pending } => draw_handoff_preview(frame, chunks[1], pending),
            Overlay::Help { scroll } => draw_help(frame, chunks[1], *scroll),
            Overlay::None => {}
        }
    }
    if let Some(notice) = &state.notice {
        let paragraph = Paragraph::new(notice.clone())
            .style(Style::default().fg(COLORS.warning))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, chunks[2]);
    }
    draw_composer(frame, state, chunks[3], &suggestions);
    draw_status(frame, state, chunks[4]);
}

fn discover_custom_commands(cwd: &str) -> Vec<(String, String)> {
    let mut commands = Vec::new();
    let dirs = [
        std::path::PathBuf::from(cwd)
            .join(".baton")
            .join("commands"),
        std::path::PathBuf::from(cwd)
            .join(".claude")
            .join("commands"),
    ];
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
                    if let (Some(name), Ok(contents)) = (
                        path.file_stem().and_then(|name| name.to_str()),
                        std::fs::read_to_string(&path),
                    ) {
                        commands.push((format!("/{name}"), contents.trim().to_string()));
                    }
                }
            }
        }
    }
    commands
}

fn handle_mcp_command(state: &mut TuiState, action: &str, args: &[String]) {
    let mut registry = sync::load_mcp_registry(&state.home);
    match action {
        "list" => {
            if registry.servers.is_empty() {
                state.notice = Some(
                    "no MCP servers configured. Use /mcp add <name> <command> [args...]".into(),
                );
            } else {
                let lines: Vec<String> = registry
                    .servers
                    .iter()
                    .map(|(name, server)| {
                        format!("  {name}: {} {}", server.command, server.args.join(" "))
                    })
                    .collect();
                state.notice = Some(format!("MCP servers:\n{}", lines.join("\n")));
            }
        }
        "add" => {
            if args.len() < 2 {
                state.notice = Some("usage: /mcp add <name> <command> [args...]".into());
                return;
            }
            let name = args[0].clone();
            let command = args[1].clone();
            let server_args: Vec<String> = args[2..].to_vec();
            registry.servers.insert(
                name.clone(),
                sync::McpServerConfig {
                    command,
                    args: server_args,
                    env: Default::default(),
                },
            );
            match sync::save_mcp_registry(&state.home, &registry) {
                Ok(()) => {
                    state.notice = Some(format!(
                        "added MCP server {name}. Run /mcp sync to push to all harnesses"
                    ))
                }
                Err(error) => state.notice = Some(format!("cannot save: {error}")),
            }
        }
        "remove" => match args.first() {
            Some(name) => {
                if registry.servers.remove(name).is_some() {
                    match sync::save_mcp_registry(&state.home, &registry) {
                        Ok(()) => state.notice = Some(format!("removed MCP server {name}")),
                        Err(error) => state.notice = Some(format!("cannot save: {error}")),
                    }
                } else {
                    state.notice = Some(format!("no MCP server named {name}"));
                }
            }
            None => state.notice = Some("usage: /mcp remove <name>".into()),
        },
        "sync" => match sync::sync_mcp_to_all(&registry) {
            Ok(results) => {
                let lines: Vec<String> = results
                    .iter()
                    .map(|(harness, names)| format!("  {harness}: {} servers synced", names.len()))
                    .collect();
                state.notice = Some(format!("MCP sync complete\n{}", lines.join("\n")));
            }
            Err(error) => state.notice = Some(format!("sync failed: {error}")),
        },
        other => {
            state.notice = Some(format!(
                "unknown /mcp action {other}. Use list, add, remove, or sync"
            ))
        }
    }
}

/// `/model` opens the same picker `/switch` uses, but choosing a model must
/// not change the session mode.
fn open_model_picker(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    engine_command_sender: &tokio::sync::mpsc::UnboundedSender<EngineCommand>,
    provider: ProviderId,
) {
    // The live catalog request targets this thread, so it has to exist first.
    // A new thread is only persisted on submit.
    let _ = ensure_persisted(&store.lock().unwrap(), &mut state.thread);
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let configured = resolved.for_provider(provider).model.clone();
    let current = if provider == state.thread.current_provider {
        state.thread.current_model.clone()
    } else {
        None
    };
    let mut models: Vec<String> = crate::models::catalog(provider)
        .iter()
        .map(|model| model.to_string())
        .collect();
    for extra in [Some(configured.clone()), current.clone()]
        .into_iter()
        .flatten()
    {
        if !models.contains(&extra) {
            models.insert(0, extra);
        }
    }
    let selected = current
        .or(Some(configured))
        .and_then(|active| models.iter().position(|model| *model == active))
        .unwrap_or(0);
    state.model_request_id = state.model_request_id.wrapping_add(1);
    let _ = engine_command_sender.send(EngineCommand::ListModels {
        thread_id: state.thread.id.clone(),
        provider,
        request_id: state.model_request_id,
    });
    state.overlay = Overlay::ModelPicker {
        provider,
        models,
        selected,
        filter: String::new(),
        switch_mode: false,
    };
}

fn set_current_model(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, model: String) {
    let result = {
        let guard = store.lock().unwrap();
        ensure_persisted(&guard, &mut state.thread)
            .and_then(|()| guard.set_thread_model(&state.thread.id, &model))
    };
    match result {
        Ok(()) => {
            state.thread.current_model = Some(model.clone());
            state.overlay = Overlay::None;
            state.notice = Some(format!("model set to {model}"));
        }
        Err(error) => state.notice = Some(format!("cannot set model: {error}")),
    }
}

fn open_run_report(state: &mut TuiState, report: orchestrate::RunReport) {
    let id = report.run_id.clone();
    state.orchestration_report = Some(report);
    state.orchestration_scroll = 0;
    state.orchestration_selected = 0;
    state.orchestration_integrate_report = None;
    state.orchestration_confirm_ship = false;
    state.orchestration_ship_report = None;
    state.notice = Some(format!("opened run {}", &id[..8.min(id.len())]));
}

fn perform_switch(
    state: &mut TuiState,
    store: &Arc<Mutex<BatonStore>>,
    provider: ProviderId,
    model: Option<String>,
) {
    if let Some(hint) = crate::doctor::missing_provider_hint(provider) {
        state.notice = Some(hint);
        return;
    }
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let default_model = resolved.for_provider(provider).model.clone();
    let display_model = model.clone().unwrap_or(default_model);
    let result = {
        let guard = store.lock().unwrap();
        let result = ensure_persisted(&guard, &mut state.thread)
            .and_then(|()| guard.set_thread_provider(&state.thread.id, provider, model.clone()));
        if result.is_ok() && !provider.supports_effort() {
            guard.set_thread_effort(&state.thread.id, None)
        } else {
            result
        }
    };
    match result {
        Ok(()) => {
            state.thread.current_provider = provider;
            state.thread.current_model = model.clone();
            if !provider.supports_effort() {
                state.thread.reasoning_effort = None;
            }
            state.banner_cache.borrow_mut().take();
            state.set_session_mode(store, SessionMode::Single);
            state.permission_mode =
                resolve_config(&state.home, std::path::Path::new(&state.thread.cwd))
                    .for_provider(provider)
                    .permission_mode;
            let existing = store
                .lock()
                .unwrap()
                .get_provider_session(&state.thread.id, provider)
                .unwrap_or(None);
            state.notice = Some(match existing {
                Some(session) => format!(
                    "single harness: {provider}/{display_model}, resuming native session {}",
                    &session.native_session_id[..8.min(session.native_session_id.len())]
                ),
                None => format!(
                    "single harness: {provider}/{display_model}. First turn carries a context handoff."
                ),
            });
        }
        Err(error) => state.notice = Some(format!("switch failed: {error}")),
    }
}

fn provider_label_with(provider: ProviderId, installed: bool) -> String {
    if installed {
        provider.to_string()
    } else {
        format!("{provider} (not installed)")
    }
}

fn provider_label(provider: ProviderId) -> String {
    provider_label_with(
        provider,
        crate::doctor::find_executable(provider.binary_name()).is_some(),
    )
}

fn draw_switch_picker(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, selected: usize) {
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let mut lines: Vec<Line> = vec![Line::styled(
        "switch harness · enter select · esc cancel",
        Style::default().fg(COLORS.muted),
    )];
    for (index, provider) in PROVIDERS.iter().enumerate() {
        let provider_config = resolved.for_provider(*provider);
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let marker = if *provider == state.thread.current_provider {
            "●"
        } else {
            " "
        };
        lines.push(Line::styled(
            format!(
                "❯ {marker} {} · {} · {}",
                provider_label(*provider),
                provider_config.model,
                describe_auth(provider_config)
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_model_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    provider: ProviderId,
    models: &[String],
    selected: usize,
    filter: &str,
) {
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let selected_model = if state.thread.current_provider == provider {
        state
            .thread
            .current_model
            .clone()
            .unwrap_or_else(|| resolved.for_provider(provider).model.clone())
    } else {
        resolved.for_provider(provider).model.clone()
    };
    let filtered = model_filter_indices(models, filter);
    let visible = filtered.len().min(8);
    let start = if visible == 0 || filtered.len() <= visible {
        0
    } else {
        selected
            .saturating_sub(visible / 2)
            .min(filtered.len() - visible)
    };
    let end = (start + visible).min(filtered.len());
    let filter_label = if filter.is_empty() {
        "type to filter".to_string()
    } else {
        format!("filter \"{filter}\"")
    };
    let position = if filtered.is_empty() {
        0
    } else {
        selected.min(filtered.len() - 1) + 1
    };
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "{provider} models · {position}/{} · {filter_label} · enter · esc",
            filtered.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (offset, model_index) in filtered[start..end].iter().enumerate() {
        let index = start + offset;
        let model = &models[*model_index];
        let marker = if *model == selected_model { "●" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ {marker} {model}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_settings_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    provider: ProviderId,
    categories: &[SettingsCategory],
    category_index: usize,
    value_index: usize,
) {
    let mut lines: Vec<Line> = vec![Line::styled(
        format!("{provider} + global · ↑↓ categories · ←→ values · enter apply · esc"),
        Style::default().fg(COLORS.muted),
    )];
    let visible = categories.len().min(5);
    let start = if category_index < visible {
        0
    } else {
        (category_index + 1 - visible).min(categories.len().saturating_sub(visible))
    };
    for (offset, category) in categories[start..start + visible].iter().enumerate() {
        let index = start + offset;
        let style = if index == category_index {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        if category.action == SettingsAction::ReadOnly {
            lines.push(Line::styled(
                format!("❯ {} · read-only", category.label),
                style,
            ));
        } else {
            let shown_index = if index == category_index {
                value_index
            } else {
                category.current
            };
            let shown_value = category
                .values
                .get(shown_index)
                .map(|value| value.as_str())
                .unwrap_or("?");
            let mut suffix = String::new();
            if index == category_index && shown_index != category.current {
                if let Some(current) = category.values.get(category.current) {
                    suffix.push_str(&format!(" · current {current}"));
                }
            }
            lines.push(Line::styled(
                format!("❯ {}: {shown_value}{suffix}", category.label),
                style,
            ));
        }
    }
    if let Some(category) = categories.get(category_index) {
        let options = category
            .values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                if index == value_index {
                    format!("[{value}]")
                } else {
                    value.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        lines.push(Line::styled(
            format!("options: {options}"),
            Style::default().fg(COLORS.muted),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_mcp_picker(frame: &mut ratatui::Frame, area: Rect, selected: usize) {
    let actions = [
        "list servers",
        "add server (typed)",
        "remove server (typed)",
        "sync to all harnesses",
    ];
    let mut lines: Vec<Line> = vec![Line::styled(
        "MCP servers · enter select · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, action) in actions.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ {action}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_roles_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    roles: &[crate::roles::RoleSpec],
    selected: usize,
) {
    let selected_role = roles.get(selected);
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "roles ({}) · ↑↓ select · enter details · esc close",
            roles.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (index, role) in roles.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let effort = role
            .effort
            .as_deref()
            .map(|effort| format!("@{effort}"))
            .unwrap_or_default();
        lines.push(Line::styled(
            format!(
                "❯ {} · {}/{}{effort} · config {} · prompt {}",
                role.id.as_str(),
                role.provider,
                role.model,
                role.config_source.as_str(),
                role.prompt_source.as_str()
            ),
            style,
        ));
    }
    if let Some(role) = selected_role {
        let config_path = role.config_path.display().to_string();
        let config_path = crate::sanitize::sanitize_terminal_text(&config_path);
        lines.push(Line::styled(
            format!("config file: {}", config_path),
            Style::default().fg(COLORS.muted),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_run_picker(frame: &mut ratatui::Frame, area: Rect, runs: &[RunChoice], selected: usize) {
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "orchestration runs ({}) · enter opens · esc close",
            runs.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (index, run) in runs.iter().take(8).enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ {}", run.label), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_copy_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    replies: &[ReplyChoice],
    selected: usize,
) {
    let mut lines: Vec<Line> = vec![Line::styled(
        format!("copy reply ({}) · enter copies · esc close", replies.len()),
        Style::default().fg(COLORS.muted),
    )];
    for (index, reply) in replies.iter().take(8).enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let preview: String = reply
            .text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(70)
            .collect();
        lines.push(Line::styled(
            format!("❯ {} · {preview}", reply.position),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn is_insertable_skill_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    let mut has_letter = first.is_ascii_alphabetic();
    let valid = characters.all(|character| {
        has_letter |= character.is_ascii_alphabetic();
        character.is_ascii_alphanumeric() || matches!(character, ':' | '_' | '-')
    });
    valid && has_letter
}

fn skill_label(value: &str, max_chars: usize) -> String {
    let sanitized = crate::sanitize::sanitize_terminal_text(value);
    let mut label = sanitized
        .chars()
        .take(max_chars)
        .map(|character| match character {
            '\n' | '\t' => crate::sanitize::REPLACEMENT,
            other => other,
        })
        .collect::<String>();
    if sanitized.chars().count() > max_chars {
        label.push('…');
    }
    label
}

fn insert_skill(state: &mut TuiState, name: &str, source: &str) -> bool {
    if name.eq_ignore_ascii_case("memories") {
        state.notice = Some("skill name $memories is reserved".into());
        return false;
    }
    if !is_insertable_skill_name(name) {
        state.notice = Some("skill name cannot be inserted".into());
        return false;
    }
    if !matches!(source, "claude" | "codex") {
        state.notice = Some("skill source cannot be inserted".into());
        return false;
    }
    let byte = char_to_byte(&state.input, state.input_cursor);
    let needs_separator = state.input[..byte]
        .chars()
        .next_back()
        .is_some_and(|character| !character.is_whitespace());
    let invocation = if needs_separator {
        format!(" ${name} ")
    } else {
        format!("${name} ")
    };
    state.insert_input_str(&invocation);
    state.overlay = Overlay::None;
    let mut notice = format!("inserted ${name} ({source})");
    if source != state.thread.current_provider.as_str() {
        notice = format!("{notice} · switch to {source} before sending");
    }
    if state.thread.session_mode == SessionMode::Orchestrate {
        notice = format!("{notice} · /orchestrate off before sending");
    }
    state.notice = Some(notice);
    true
}

fn draw_skills_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    skills: &[(String, String)],
    selected: usize,
) {
    let visible = (area.height.saturating_sub(3) as usize).min(8);
    let selected = selected.min(skills.len().saturating_sub(1));
    let start = if visible == 0 || skills.len() <= visible {
        0
    } else {
        selected
            .saturating_sub(visible - 1)
            .min(skills.len() - visible)
    };
    let position = if skills.len() > visible {
        format!(" · {}/{}", selected + 1, skills.len())
    } else {
        String::new()
    };
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "skills ({}){position} · ↑↓ select · enter insert · esc close",
            skills.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (index, (name, source)) in skills.iter().enumerate().skip(start).take(visible) {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        let name = skill_label(name, 64);
        let source = skill_label(source, 16);
        lines.push(Line::styled(format!("{cursor} {name} ({source})"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_memory_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    listing: &crate::memory_files::MemoryListing,
    selected: usize,
) {
    let rows = listing.iter();
    let count = listing.row_count();
    let selected = selected.min(count.saturating_sub(1));
    let (start, visible) = memory_picker_window(listing, selected, area.height);
    let position = if count > visible {
        format!(" · {}/{}", selected + 1, count)
    } else {
        String::new()
    };
    let read_only_toggle = listing
        .row(selected)
        .map(|(_, row)| {
            row.action == crate::memory_files::MemoryAction::ToggleAutoMemory
                && !listing.auto_memory.can_toggle
        })
        .unwrap_or(false);
    let action_hint = if read_only_toggle {
        "↑↓ select · auto-memory read-only · enter open · esc close"
    } else {
        "↑↓ select · ←→ toggle · enter open/toggle · esc close"
    };
    let mut lines: Vec<Line> = vec![Line::styled(
        format!("Memory{position} · {action_hint}"),
        Style::default().fg(COLORS.muted),
    )];
    let mut current_section = "";
    for (index, (section, row)) in rows.enumerate().skip(start).take(visible) {
        if section.title != current_section {
            current_section = section.title;
            lines.push(Line::styled(
                current_section,
                Style::default()
                    .fg(COLORS.secondary)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        let label = crate::sanitize::sanitize_terminal_text(&row.label);
        let detail = crate::sanitize::sanitize_terminal_text(&row.detail);
        lines.push(Line::styled(format!("{cursor} {label}  {detail}"), style));
    }
    for warning in listing.warnings.iter().take(3) {
        let warning = crate::sanitize::sanitize_terminal_text(warning);
        lines.push(Line::styled(
            format!("! {warning}"),
            Style::default().fg(COLORS.warning),
        ));
    }
    if listing.warnings.len() > 3 {
        lines.push(Line::styled(
            format!("! and {} more warning(s)", listing.warnings.len() - 3),
            Style::default().fg(COLORS.warning),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn memory_picker_window(
    listing: &crate::memory_files::MemoryListing,
    selected: usize,
    height: u16,
) -> (usize, usize) {
    let total = listing.row_count();
    if total == 0 {
        return (0, 0);
    }
    let inner = height.saturating_sub(2) as usize;
    let titles = listing
        .iter()
        .map(|(section, _)| section.title)
        .collect::<Vec<_>>();
    let warning_lines = listing.warnings.len().min(3) + usize::from(listing.warnings.len() > 3);
    let mut visible = total.min(10);
    loop {
        let start = if total <= visible {
            0
        } else {
            selected.saturating_sub(visible - 1).min(total - visible)
        };
        let headers = 1 + titles[start..start + visible]
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .count();
        let needed = 1 + headers + visible + warning_lines;
        if needed <= inner || visible <= 1 {
            return (start, visible);
        }
        visible -= 1;
    }
}

fn git_line(value: &str) -> String {
    let flattened = value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    crate::sanitize::sanitize_terminal_text(&flattened).into_owned()
}

fn git_scroll_key(code: KeyCode, scroll: usize, max: usize) -> Option<usize> {
    match code {
        KeyCode::Up => Some(scroll.saturating_sub(1)),
        KeyCode::Down => Some((scroll + 1).min(max)),
        KeyCode::PageUp => Some(scroll.saturating_sub(8)),
        KeyCode::PageDown => Some((scroll + 8).min(max)),
        KeyCode::Home => Some(0),
        KeyCode::End => Some(max),
        _ => None,
    }
}

fn draw_git_merge_picker(frame: &mut ratatui::Frame, area: Rect, selected: usize) {
    let rows = [
        ("Squash and merge", "one commit on the base branch"),
        ("Create a merge commit", "keep the branch history"),
        ("Rebase and merge", "replay the commits onto the base"),
        ("Cancel", "esc"),
    ];
    let mut lines = vec![Line::styled(
        "Merge pull request · ↑↓ select · enter · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, (label, detail)) in rows.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        lines.push(Line::styled(format!("{cursor} {label}  {detail}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_merge_confirm(
    frame: &mut ratatui::Frame,
    area: Rect,
    plan: &crate::git_workflow::PrMergePlan,
) {
    let width = area.width.saturating_sub(2) as usize;
    let lines = vec![
        Line::styled(
            format!(
                "Merge pull request #{} · {} · enter confirms · esc cancels",
                plan.number,
                plan.method.label()
            ),
            Style::default()
                .fg(COLORS.secondary)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            truncate_chars(&format!("repo: {}", plan.root.display()), width),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            truncate_chars(
                &format!(
                    "branch: {} · head: {}",
                    plan.branch,
                    &plan.head_oid[..8.min(plan.head_oid.len())]
                ),
                width,
            ),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            truncate_chars(&format!("title: {}", git_line(&plan.title)), width),
            Style::default().fg(COLORS.text),
        ),
        Line::styled(
            truncate_chars(&format!("url: {}", git_line(&plan.url)), width),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            "the merge runs on the forge; the local branch is not changed".to_string(),
            Style::default().fg(COLORS.warning),
        ),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_review_picker(frame: &mut ratatui::Frame, area: Rect, selected: usize) {
    let rows = [
        ("Approve", "approve the current pull request"),
        ("Request changes", "return the composer for a reason"),
        ("Comment", "return the composer for a comment"),
        ("Cancel", "esc"),
    ];
    let mut lines = vec![Line::styled(
        "Review pull request · ↑↓ select · enter · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, (label, detail)) in rows.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        lines.push(Line::styled(format!("{cursor} {label}  {detail}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_review_confirm(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    plan: &crate::git_workflow::PrReviewPlan,
    scroll: usize,
) {
    let width = area.width.saturating_sub(2) as usize;
    let mut lines = vec![
        Line::styled(
            format!(
                "Review pull request #{} · {} · enter confirms · esc cancels",
                plan.number,
                plan.action.label()
            ),
            Style::default()
                .fg(COLORS.secondary)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            truncate_chars(&format!("repo: {}", plan.root.display()), width),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            truncate_chars(
                &format!(
                    "branch: {} · head: {}",
                    plan.branch,
                    &plan.head_oid[..8.min(plan.head_oid.len())]
                ),
                width,
            ),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            truncate_chars(&format!("title: {}", git_line(&plan.title)), width),
            Style::default().fg(COLORS.text),
        ),
        Line::styled(
            truncate_chars(&format!("url: {}", git_line(&plan.url)), width),
            Style::default().fg(COLORS.muted),
        ),
    ];
    if let Some(body) = plan.body.as_deref() {
        lines.push(Line::styled(
            "body:".to_string(),
            Style::default().fg(COLORS.muted),
        ));
        let visible = body.lines().count().min(10);
        state
            .git_pr_scroll_max
            .set(body.lines().count().saturating_sub(visible));
        for line in body.lines().skip(scroll).take(visible) {
            lines.push(Line::styled(
                truncate_chars(&format!("  {line}"), width),
                Style::default().fg(COLORS.text),
            ));
        }
    } else {
        state.git_pr_scroll_max.set(0);
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    status: &crate::git_workflow::GitStatus,
    selected: usize,
    blocked: Option<&str>,
) {
    let files = status.changed_files();
    let staged = status.staged_files();
    let upstream = match status.upstream.as_deref() {
        Some(upstream) => format!(
            "{upstream} · ahead {} · behind {}",
            status.ahead, status.behind
        ),
        None => "no upstream".to_string(),
    };
    let rows = [
        (
            "Status".to_string(),
            format!(
                "{} · {} changed · {upstream}",
                git_line(&status.branch),
                files.len()
            ),
        ),
        (
            "Commit all changes".to_string(),
            if files.is_empty() {
                "nothing to commit".to_string()
            } else {
                format!(
                    "whole repo · {} · {} file(s)",
                    git_line(&crate::git_workflow::generate_message(&files)),
                    files.len()
                )
            },
        ),
        (
            "Commit staged changes".to_string(),
            if staged.is_empty() {
                "nothing staged".to_string()
            } else {
                format!("staged index only · {} file(s)", staged.len())
            },
        ),
        (
            "Push current branch".to_string(),
            match status.upstream.as_deref() {
                Some(upstream) => format!("upstream {}", git_line(upstream)),
                None => "choose a remote".to_string(),
            },
        ),
        (
            "Checks".to_string(),
            "GitHub pull request checks".to_string(),
        ),
        (
            "Open pull request".to_string(),
            "gh pr create with a title and body confirmation".to_string(),
        ),
        (
            "Review pull request".to_string(),
            "approve, request changes, or comment".to_string(),
        ),
        (
            "Merge pull request".to_string(),
            "squash, merge commit, or rebase after confirmation".to_string(),
        ),
        ("Cancel".to_string(), "esc".to_string()),
    ];
    let mut lines = vec![Line::styled(
        "Git · whole repository · ↑↓ select · enter · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, (label, detail)) in rows.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        let label = git_line(label);
        let detail = git_line(detail);
        lines.push(Line::styled(format!("{cursor} {label}  {detail}"), style));
    }
    if let Some(reason) = blocked {
        lines.push(Line::styled(
            format!("! commit blocked: {}", git_line(reason)),
            Style::default().fg(COLORS.warning),
        ));
    }
    if let Some(operation) = status.operation.as_deref() {
        lines.push(Line::styled(
            format!("! {operation} in progress"),
            Style::default().fg(COLORS.warning),
        ));
    }
    if status.conflicts {
        lines.push(Line::styled(
            "! unresolved conflicts; commit is blocked",
            Style::default().fg(COLORS.warning),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_status(
    frame: &mut ratatui::Frame,
    area: Rect,
    status: &crate::git_workflow::GitStatus,
    scroll: usize,
) {
    let changes = status.display_changes();
    let upstream = match status.upstream.as_deref() {
        Some(upstream) => format!(
            "upstream {} · ahead {} · behind {}",
            git_line(upstream),
            status.ahead,
            status.behind
        ),
        None => "no upstream".to_string(),
    };
    let mut lines = vec![
        Line::styled(
            format!(
                "Git status · {} · {} changed · ↑↓ scroll · esc close",
                git_line(&status.branch),
                changes.len()
            ),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(upstream, Style::default().fg(COLORS.secondary)),
    ];
    if let Some(operation) = status.operation.as_deref() {
        lines.push(Line::styled(
            format!("! {operation} in progress"),
            Style::default().fg(COLORS.warning),
        ));
    }
    if status.conflicts {
        lines.push(Line::styled(
            "! unresolved conflicts; commit is blocked",
            Style::default().fg(COLORS.warning),
        ));
    }
    if changes.is_empty() {
        lines.push(Line::styled(
            "working tree clean",
            Style::default().fg(COLORS.muted),
        ));
    } else {
        let warning_rows = usize::from(status.operation.is_some()) + usize::from(status.conflicts);
        let visible = (area.height.saturating_sub(5 + warning_rows as u16) as usize).max(1);
        let start = scroll.min(changes.len().saturating_sub(visible));
        let end = (start + visible).min(changes.len());
        for change in &changes[start..end] {
            lines.push(Line::styled(
                format!("  {}", git_line(change)),
                Style::default().fg(COLORS.muted),
            ));
        }
        if end < changes.len() {
            lines.push(Line::styled(
                format!("  ... {} more below", changes.len() - end),
                Style::default().fg(COLORS.muted),
            ));
        }
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_confirm(
    frame: &mut ratatui::Frame,
    area: Rect,
    plan: &crate::git_workflow::CommitPlan,
    scroll: usize,
) {
    let visible = (area.height.saturating_sub(7) as usize).max(1);
    let start = scroll.min(plan.files.len().saturating_sub(visible));
    let end = (start + visible).min(plan.files.len());
    let range = if plan.files.is_empty() {
        String::new()
    } else {
        format!(" · files {}-{}/{}", start + 1, end, plan.files.len())
    };
    let warning = match plan.mode {
        crate::git_workflow::CommitMode::All => {
            "! stages all changes in this worktree; untracked ignored files stay out; force-added ignored files are included · no push or PR"
        }
        crate::git_workflow::CommitMode::Staged => {
            "! commits only the staged index; force-added ignored files are included · no push or PR"
        }
    };
    let mut lines = vec![
        Line::styled(
            "Commit · enter confirm · esc cancel",
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            format!(
                "branch {} · {}{range}",
                git_line(&plan.branch),
                plan.mode.label(),
            ),
            Style::default().fg(COLORS.secondary),
        ),
        Line::styled(
            format!("message: {}", git_line(&plan.message)),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(warning, Style::default().fg(COLORS.warning)),
    ];
    for file in &plan.files[start..end] {
        lines.push(Line::styled(
            format!("  {}", git_line(file)),
            Style::default().fg(COLORS.muted),
        ));
    }
    if end < plan.files.len() {
        lines.push(Line::styled(
            format!("  ... {} more below", plan.files.len() - end),
            Style::default().fg(COLORS.muted),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_push_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    targets: &[crate::git_workflow::PushTarget],
    selected: usize,
) {
    let count = targets.len() + 1;
    let visible = (area.height.saturating_sub(3) as usize).min(8).min(count);
    let start = selected
        .saturating_sub(visible.saturating_sub(1))
        .min(count.saturating_sub(visible));
    let mut lines = vec![Line::styled(
        "Git push · ↑↓ select · enter confirm · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for index in start..(start + visible).min(count) {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        if let Some(target) = targets.get(index) {
            let detail = if target.upstream {
                format!(
                    "upstream · ahead {} · behind {}",
                    target.ahead, target.behind
                )
            } else {
                "same-name branch · not tracked".to_string()
            };
            lines.push(Line::styled(
                format!(
                    "{cursor} {}/{}  {}",
                    git_line(&target.remote),
                    git_line(&target.remote_branch),
                    git_line(&detail)
                ),
                style,
            ));
        } else {
            lines.push(Line::styled(format!("{cursor} Cancel  esc"), style));
        }
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_push_confirm(
    frame: &mut ratatui::Frame,
    area: Rect,
    plan: &crate::git_workflow::PushPlan,
) {
    let tracking = if plan.upstream {
        format!("ahead {} · behind {}", plan.ahead, plan.behind)
    } else {
        "not tracked · same-name branch · upstream unchanged".to_string()
    };
    let lines = vec![
        Line::styled(
            "Push · enter confirm · esc cancel",
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            format!(
                "branch {} -> {}/{}",
                git_line(&plan.branch),
                git_line(&plan.remote),
                git_line(&plan.remote_branch)
            ),
            Style::default().fg(COLORS.secondary),
        ),
        Line::styled(git_line(&tracking), Style::default().fg(COLORS.muted)),
        Line::styled(
            "! never force · no pull or merge · terminal prompt disabled; helper or SSH may prompt",
            Style::default().fg(COLORS.warning),
        ),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_mode_picker(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, selected: usize) {
    let modes = ["default", "acceptEdits", "bypassPermissions", "plan"];
    let mut lines: Vec<Line> = vec![Line::styled(
        "permission mode · enter select · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, mode) in modes.iter().enumerate() {
        let is_current = state.permission_mode.as_str() == *mode;
        let marker = if is_current { "●" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ {marker} {mode}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_effort_picker(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, selected: usize) {
    let levels = ["default", "low", "medium", "high", "xhigh", "max"];
    let current = state
        .thread
        .reasoning_effort
        .as_deref()
        .unwrap_or("default");
    let mut lines: Vec<Line> = vec![Line::styled(
        "reasoning effort · enter select · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, level) in levels.iter().enumerate() {
        let marker = if *level == current { "●" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ {marker} {level}"), style));
    }
    if !state.thread.current_provider.supports_effort() {
        lines.push(Line::styled(
            format!("{} uses the harness default", state.thread.current_provider),
            Style::default().fg(COLORS.warning),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn is_agent_label(label: &str) -> bool {
    label.starts_with("Task ") || label.starts_with("Agent ")
}

fn agent_entries(state: &TuiState) -> Vec<AgentEntry> {
    let mut entries: Vec<AgentEntry> = Vec::new();
    for line in &state.tool_lines {
        if !is_agent_label(&line.label) {
            continue;
        }
        let status = match line.status {
            ToolStatus::Running => "running",
            ToolStatus::Done => "done",
            ToolStatus::Failed => "failed",
        };
        if entries
            .iter()
            .any(|entry| entry.label == line.label && entry.status == status)
        {
            continue;
        }
        entries.push(AgentEntry {
            id: line.id.clone(),
            label: line.label.clone(),
            status: status.to_string(),
            turn: 0,
            live: true,
        });
    }
    for message in tool_messages(state, None) {
        let Some((marker, label)) = message.text.split_once(' ') else {
            continue;
        };
        if !is_agent_label(label) {
            continue;
        }
        let status = match marker {
            "✓" => "done",
            "✗" => "failed",
            _ => "running",
        };
        if entries
            .iter()
            .any(|entry| entry.label == label && entry.status == status)
        {
            continue;
        }
        entries.push(AgentEntry {
            id: None,
            label: label.to_string(),
            status: status.to_string(),
            turn: message.turn,
            live: false,
        });
    }
    entries
}

fn draw_agents_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    entries: &[AgentEntry],
    selected: usize,
) {
    let width = area.width.saturating_sub(2) as usize;
    let mut lines = vec![Line::styled(
        format!(
            "subagents · {} · ↑↓ select · enter copies · esc close",
            entries.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (index, entry) in entries.iter().take(10).enumerate() {
        let marker = match entry.status.as_str() {
            "done" => "✓",
            "failed" => "✗",
            _ => "·",
        };
        let scope = if entry.turn > 0 {
            format!("turn {} · ", entry.turn)
        } else {
            String::new()
        };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let cursor = if index == selected { "❯" } else { " " };
        let live = if entry.live { " · live" } else { "" };
        lines.push(Line::styled(
            truncate_chars(
                &format!(
                    "{cursor} {marker} {scope}{} · {}{live}",
                    entry.label, entry.status
                ),
                width,
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn tool_messages(state: &TuiState, turn: Option<i64>) -> Vec<&MessageRow> {
    state
        .history
        .iter()
        .filter(|message| message.role == "tool" && turn.map_or(true, |turn| message.turn == turn))
        .collect()
}

fn draw_command_list(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    selected: usize,
    expanded: bool,
    turn: Option<i64>,
) {
    let commands = tool_messages(state, turn);
    let width = area.width.saturating_sub(2) as usize;
    let scope = match turn {
        Some(turn) => format!("turn {turn}"),
        None => "all turns".to_string(),
    };
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "tool calls · {scope} · {} · ↑↓ select · enter expand · y copy · esc close",
            commands.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    let extra = if expanded { 4 } else { 0 };
    let visible = area.height.saturating_sub(3 + extra) as usize;
    let visible = visible.max(1);
    let selected = selected.min(commands.len().saturating_sub(1));
    let start = if commands.len() <= visible {
        0
    } else {
        selected
            .saturating_sub(visible / 2)
            .min(commands.len() - visible)
    };
    for (index, message) in commands.iter().enumerate().skip(start).take(visible) {
        let marker = if index == selected { "›" } else { " " };
        let provider = message.provider.as_deref().unwrap_or("-");
        let text = format!(
            "{marker} turn {} · {provider} · {}",
            message.turn, message.text
        );
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.text)
        };
        lines.push(Line::styled(truncate_chars(&text, width), style));
    }
    if expanded {
        if let Some(message) = commands.get(selected) {
            lines.push(Line::styled(
                "── expanded ──",
                Style::default().fg(COLORS.muted),
            ));
            for line in message.text.lines().take(3) {
                lines.push(Line::styled(
                    truncate_chars(line, width),
                    Style::default().fg(COLORS.text),
                ));
            }
            if state
                .history
                .iter()
                .any(|candidate| candidate.role == "diff" && candidate.turn == message.turn)
            {
                lines.push(Line::styled(
                    format!("diff available · /review {}", message.turn),
                    Style::default().fg(COLORS.secondary),
                ));
            }
        }
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn auth_choices() -> impl Iterator<Item = (ProviderId, crate::config::AuthMode)> {
    PROVIDERS.into_iter().flat_map(|provider| {
        [
            (provider, crate::config::AuthMode::Subscription),
            (provider, crate::config::AuthMode::Api),
        ]
    })
}

fn auth_usage() -> String {
    let providers = PROVIDERS
        .iter()
        .map(|provider| provider.as_str())
        .collect::<Vec<_>>()
        .join("|");
    format!("auth <{providers}> subscription|api")
}

fn apply_auth_mode(
    state: &mut TuiState,
    provider: ProviderId,
    mode: crate::config::AuthMode,
) -> bool {
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let provider_config = resolved.for_provider(provider);
    if mode == crate::config::AuthMode::Api && provider_config.api_key.is_none() {
        state.notice = Some(format!(
            "no API key for {provider}. Set {} in the environment, the harness config, or config.json.",
            provider_config.api_key_env_name
        ));
        return false;
    }
    let mut file = match load_config_file_strict(&state.home) {
        Ok(file) => file.unwrap_or_default(),
        Err(error) => {
            state.notice = Some(format!("cannot read config: {error}"));
            return false;
        }
    };
    file.providers
        .entry(provider.as_str().to_string())
        .or_default()
        .mode = Some(mode);
    if let Err(error) = save_config_file(&state.home, &file) {
        state.notice = Some(format!("cannot save config: {error}"));
        return false;
    }
    state.banner_cache.borrow_mut().take();
    state.notice = Some(format!("{provider} billing set to {}", mode.as_str()));
    true
}

fn draw_auth_picker(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, selected: usize) {
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let count = PROVIDERS.len() * 2;
    let selected = selected.min(count.saturating_sub(1));
    let visible = count.min((area.height as usize).saturating_sub(3)).max(1);
    let start = if count <= visible {
        0
    } else {
        selected.saturating_sub(visible / 2).min(count - visible)
    };
    let position = format!(" · {}/{}", selected + 1, count);
    let mut lines: Vec<Line> = vec![Line::styled(
        format!("billing mode{position} · ↑↓ select · enter apply · esc close"),
        Style::default().fg(COLORS.muted),
    )];
    for (index, (provider, mode)) in auth_choices().enumerate().skip(start).take(visible) {
        let config = resolved.for_provider(provider);
        let is_api = mode == crate::config::AuthMode::Api;
        let marker = if config.mode == mode { "●" } else { " " };
        let detail = if is_api {
            let env_name = crate::sanitize::sanitize_terminal_text(&config.api_key_env_name);
            if config.api_key.is_some() {
                format!("key {env_name}")
            } else {
                format!("missing {env_name}")
            }
        } else {
            "harness login".to_string()
        };
        let mode_label = if is_api { "api" } else { "subscription" };
        let cursor = if index == selected { "❯" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(
            format!(
                "{cursor} {marker} {} {mode_label} · {detail}",
                provider_label(provider)
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn open_runs_picker(state: &mut TuiState, store: &Arc<Mutex<BatonStore>>, include_archived: bool) {
    let runs = store
        .lock()
        .unwrap()
        .list_orchestration_runs(10)
        .unwrap_or_default()
        .into_iter()
        .filter(|run| include_archived || run.archived_at.is_none())
        .collect::<Vec<_>>();
    if runs.is_empty() {
        state.notice = Some(if include_archived {
            "no orchestration runs yet".to_string()
        } else {
            "no active orchestration runs; /runs --all includes archived runs".to_string()
        });
        return;
    }
    let choices: Vec<RunChoice> = runs
        .iter()
        .map(|run| RunChoice {
            id: run.id.clone(),
            label: format!(
                "{}  {:<9}  {}{}",
                &run.id[..8.min(run.id.len())],
                run.status,
                run.summary.as_deref().unwrap_or(&run.goal),
                if run.archived_at.is_some() {
                    " (archived)"
                } else {
                    ""
                }
            ),
        })
        .collect();
    state.overlay = Overlay::RunPicker {
        selected: 0,
        runs: choices,
    };
}

fn draw_orchestrate_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    selected: usize,
) {
    let rows = [
        (
            "Orchestrate mode",
            "prompts spawn worker harnesses".to_string(),
        ),
        (
            "Single harness mode",
            "prompts run on the current provider".to_string(),
        ),
        (
            "Plan-only goal",
            "preview the plan before any worker starts".to_string(),
        ),
        ("Recent runs", "open the stored run list".to_string()),
    ];
    let mut lines = vec![Line::styled(
        format!(
            "orchestrate · current: {} · ↑↓ select · enter · esc close",
            state.thread.session_mode.as_str()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (index, (label, detail)) in rows.iter().enumerate() {
        let active = (index == 0 && state.thread.session_mode == SessionMode::Orchestrate)
            || (index == 1 && state.thread.session_mode == SessionMode::Single);
        let cursor = if index == selected { "❯" } else { " " };
        let marker = if active { "●" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(
            format!("{cursor} {marker} {label} · {detail}"),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_goal_picker(frame: &mut ratatui::Frame, area: Rect, state: &TuiState, selected: usize) {
    let current = match (&state.goal, state.goal_paused) {
        (Some(goal), true) => format!("{goal} (paused)"),
        (Some(goal), false) => goal.clone(),
        (None, _) => "none".to_string(),
    };
    let rows = [
        (
            "Set a new goal",
            "start typing the done criteria".to_string(),
        ),
        ("Pause goal", "stop injecting it into new turns".to_string()),
        ("Resume goal", "inject it into new turns again".to_string()),
        ("Clear goal", "remove it from this thread".to_string()),
    ];
    let mut lines = vec![Line::styled(
        truncate_chars(
            &format!("goal · current: {current} · ↑↓ select · enter · esc close"),
            area.width.saturating_sub(2) as usize,
        ),
        Style::default().fg(COLORS.muted),
    )];
    for (index, (label, detail)) in rows.iter().enumerate() {
        let cursor = if index == selected { "❯" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("{cursor} {label} · {detail}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_queue_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    selected: usize,
    clear_armed: bool,
) {
    let count = state.queued_messages.len();
    let width = area.width.saturating_sub(2) as usize;
    let hint = if clear_armed {
        format!("queue · {count} waiting · press c again to clear · esc cancels")
    } else {
        format!(
            "queue · {count} waiting · enter send · e edit · d delete · c clear · ctrl+↑/↓ move · esc close"
        )
    };
    let mut lines = vec![Line::styled(
        truncate_chars(&hint, width),
        Style::default().fg(if clear_armed {
            COLORS.warning
        } else {
            COLORS.muted
        }),
    )];
    for (index, message) in state.queued_messages.iter().take(8).enumerate() {
        let preview: String = message
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(width.saturating_sub(6))
            .collect();
        let cursor = if index == selected { "❯" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(
            format!("{cursor} {}. {preview}", index + 1),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_auth_provider_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    provider: ProviderId,
    selected: usize,
) {
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let config = resolved.for_provider(provider);
    let mut lines = vec![Line::styled(
        format!(
            "{} billing · ↑↓ select · enter apply · esc close",
            provider_label(provider)
        ),
        Style::default().fg(COLORS.muted),
    )];
    let modes = [
        crate::config::AuthMode::Subscription,
        crate::config::AuthMode::Api,
    ];
    for (index, mode) in modes.into_iter().enumerate() {
        let is_api = mode == crate::config::AuthMode::Api;
        let marker = if config.mode == mode { "●" } else { " " };
        let detail = if is_api {
            let env_name = crate::sanitize::sanitize_terminal_text(&config.api_key_env_name);
            if config.api_key.is_some() {
                format!("key {env_name}")
            } else {
                format!("missing {env_name}")
            }
        } else {
            "harness login".to_string()
        };
        let label = if is_api { "api" } else { "subscription" };
        let cursor = if index == selected { "❯" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(
            format!("{cursor} {marker} {label} · {detail}"),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_checks(
    frame: &mut ratatui::Frame,
    area: Rect,
    report: &crate::git_workflow::PullRequestChecks,
    scroll: usize,
) {
    let pr = &report.pr;
    let visible = report.checks.len().min(12);
    let start = if report.checks.len() <= visible {
        0
    } else {
        scroll.min(report.checks.len() - visible)
    };
    let position = if report.checks.len() > visible {
        format!(" · {}/{}", start + 1, report.checks.len())
    } else {
        String::new()
    };
    let mut lines = vec![
        Line::styled(
            format!(
                "Git checks · #{} {} · {}{position} · ↑↓ scroll · esc close",
                pr.number,
                git_line(&pr.title),
                git_line(&pr.state)
            ),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            format!(
                "{} · mergeable {} · {}",
                git_line(&pr.head_ref),
                git_line(&pr.mergeable),
                git_line(&pr.url)
            ),
            Style::default().fg(COLORS.secondary),
        ),
    ];
    if report.checks.is_empty() {
        lines.push(Line::styled(
            "no checks reported for this pull request",
            Style::default().fg(COLORS.muted),
        ));
    }
    for check in report.checks.iter().skip(start).take(visible) {
        let (marker, style) = match check.bucket.as_str() {
            "pass" => ("✓", Style::default().fg(COLORS.success)),
            "fail" => ("✗", Style::default().fg(COLORS.error)),
            "pending" => ("·", Style::default().fg(COLORS.warning)),
            "skipping" => ("↷", Style::default().fg(COLORS.muted)),
            "cancel" => ("✕", Style::default().fg(COLORS.warning)),
            _ => ("·", Style::default().fg(COLORS.text)),
        };
        let state = if check.state.is_empty() {
            check.bucket.as_str()
        } else {
            check.state.as_str()
        };
        let detail = if check.description.is_empty() {
            String::new()
        } else {
            format!(" · {}", git_line(&check.description))
        };
        lines.push(Line::styled(
            format!(
                "{marker} {} · {}{detail}",
                git_line(&check.name),
                git_line(state)
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_git_pr_confirm(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    plan: &crate::git_workflow::PullRequestPlan,
    scroll: usize,
) {
    let width = area.width.saturating_sub(2).max(1) as usize;
    let inner_height = area.height.saturating_sub(2) as usize;
    let mut header = Vec::new();
    for (text, style) in [
        (
            format!(
                "Pull request · {} · {} → {}/{} · {} commit(s) · enter create · esc back",
                git_line(&plan.repo),
                git_line(&plan.branch),
                git_line(&plan.remote),
                git_line(&plan.base),
                plan.commit_count
            ),
            Style::default().fg(COLORS.muted),
        ),
        (
            format!("title: {}", git_line(&plan.title)),
            Style::default()
                .fg(COLORS.secondary)
                .add_modifier(Modifier::BOLD),
        ),
        (
            format!("head: {}", git_line(&plan.head)),
            Style::default().fg(COLORS.muted),
        ),
    ] {
        for row in wrap_text_rows(&text, width) {
            header.push(Line::styled(row, style));
        }
    }
    let body_height = inner_height.saturating_sub(header.len());
    let mut body = Vec::new();
    for line in plan.body.lines() {
        for row in wrap_text_rows(&git_line(line), width) {
            body.push(row);
        }
    }
    let start = if body.len() <= body_height {
        0
    } else {
        scroll.min(body.len() - body_height)
    };
    state
        .git_pr_scroll_max
        .set(body.len().saturating_sub(body_height));
    let mut lines = header;
    lines.extend(
        body.into_iter()
            .skip(start)
            .take(body_height)
            .map(|row| Line::styled(row, Style::default().fg(COLORS.text))),
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn wrap_text_rows(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0;
    for character in text.chars() {
        let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + character_width > width && !row.is_empty() {
            rows.push(row);
            row = String::new();
            used = 0;
        }
        row.push(character);
        used += character_width;
        if used >= width {
            rows.push(row);
            row = String::new();
            used = 0;
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

fn draw_thread_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    threads: &[ThreadChoice],
    selected: usize,
    action: ThreadPickerAction,
) {
    let heading = match action {
        ThreadPickerAction::Open => "threads · enter open · esc close",
        ThreadPickerAction::Pin => "pin · ctrl+↑/↓ move · enter toggle · esc close",
    };
    let mut lines: Vec<Line> = vec![Line::styled(heading, Style::default().fg(COLORS.muted))];
    let visible = 8;
    let start = if threads.len() <= visible {
        0
    } else {
        selected
            .saturating_sub(visible - 1)
            .min(threads.len() - visible)
    };
    for (offset, choice) in threads.iter().skip(start).take(visible).enumerate() {
        let index = start + offset;
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let pinned = if choice.pinned { "  pinned" } else { "" };
        let cursor = if index == selected { "❯" } else { " " };
        lines.push(Line::styled(
            format!(
                "{cursor} {}  {}  [{}]{}",
                choice.full_id, choice.title, choice.status, pinned,
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

struct GrepPickerView<'a> {
    matches: &'a [crate::grep::ContentMatch],
    filtered: &'a [usize],
    selected: usize,
    query: &'a str,
    base_query: &'a str,
    case_sensitive: bool,
    word: bool,
    regex: bool,
    truncated: bool,
    loading: bool,
    spinner: usize,
}

fn grep_options_label(case_sensitive: bool, word: bool, regex: bool) -> String {
    let mut parts = Vec::new();
    if case_sensitive {
        parts.push("case");
    }
    if word {
        parts.push("word");
    }
    if regex {
        parts.push("regex");
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" · {}", parts.join(" · "))
    }
}

fn draw_grep_picker(frame: &mut ratatui::Frame, area: Rect, view: GrepPickerView<'_>) {
    let GrepPickerView {
        matches,
        filtered,
        selected,
        query,
        base_query,
        case_sensitive,
        word,
        regex,
        truncated,
        loading,
        spinner,
    } = view;
    let base_query = crate::sanitize::sanitize_terminal_text(base_query);
    let base_query = base_query.as_ref();
    let filter = crate::sanitize::sanitize_terminal_text(query.trim());
    let filter = filter.as_ref();
    let options = grep_options_label(case_sensitive, word, regex);
    let filter_label = if filter.is_empty() {
        String::new()
    } else {
        format!(" · filter \"{filter}\"")
    };
    if loading {
        let spinner = SPINNER_FRAMES[spinner % SPINNER_FRAMES.len()];
        let lines = vec![
            Line::styled(
                format!("grep \"{base_query}\"{options}{filter_label} · searching {spinner}"),
                Style::default().fg(COLORS.muted),
            ),
            Line::styled(
                "searching project files · esc closes",
                Style::default().fg(COLORS.muted),
            ),
        ];
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(COLORS.border));
        frame.render_widget(Paragraph::new(lines).block(block), area);
        return;
    }
    let count = if filtered.is_empty() && !filter.is_empty() {
        if truncated {
            "0 loaded".to_string()
        } else {
            "no matches".to_string()
        }
    } else {
        filtered.len().to_string()
    };
    let action = if filter.is_empty() {
        "ctrl+o open · enter insert · esc close"
    } else {
        "ctrl+o open · enter insert · esc clears"
    };
    let heading = format!("grep \"{base_query}\"{options}{filter_label} · {count} · {action}");
    let mut lines: Vec<Line> = vec![Line::styled(heading, Style::default().fg(COLORS.muted))];
    let highlight = if filter.is_empty() {
        base_query
    } else {
        filter
    };
    let visible = 8;
    if filtered.is_empty() {
        let empty = if truncated {
            "no matches in the loaded results"
        } else {
            "no matches"
        };
        lines.push(Line::styled(empty, Style::default().fg(COLORS.muted)));
    } else {
        let start = if filtered.len() <= visible {
            0
        } else {
            selected
                .saturating_sub(visible - 1)
                .min(filtered.len() - visible)
        };
        for (offset, index) in filtered.iter().skip(start).take(visible).enumerate() {
            let position = start + offset;
            let style = if position == selected {
                Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(COLORS.muted)
            };
            let cursor = if position == selected { "❯" } else { " " };
            let matched = &matches[*index];
            let raw = format!("{}:{}  {}", matched.path, matched.line, matched.text);
            let label = crate::sanitize::sanitize_terminal_text(&raw);
            lines.push(file_row(cursor, &label, highlight, style));
        }
    }
    let hint = if truncated {
        format!("first {GREP_PICKER_LIMIT} matches · close the picker to rerun /grep <query>")
    } else if filter.is_empty() {
        "type to narrow · esc close".to_string()
    } else {
        "type to narrow · backspace edits · esc clears".to_string()
    };
    lines.push(Line::styled(hint, Style::default().fg(COLORS.muted)));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

struct FilesPickerView<'a> {
    entries: &'a [String],
    filtered: &'a [usize],
    selected: usize,
    query: &'a str,
    base_query: &'a str,
    line: Option<u64>,
    include_ignored: bool,
    truncated: bool,
    loading: bool,
    spinner: usize,
}

fn draw_help(frame: &mut ratatui::Frame, area: Rect, scroll: usize) {
    let lines = help_lines();
    let visible = (area.height as usize)
        .saturating_sub(3)
        .clamp(1, HELP_VIEW_ROWS);
    let max = lines.len().saturating_sub(visible);
    let scroll = scroll.min(max);
    let mut rendered: Vec<Line> = vec![Line::styled(
        format!(
            "help · {} commands · {} lines · ↑↓ scroll · esc close",
            SLASH_COMMANDS.len(),
            lines.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    for line in lines.iter().skip(scroll).take(visible) {
        rendered.push(Line::raw(line.clone()));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(rendered).block(block), area);
}

fn draw_issue_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    selected: usize,
    issues: &[crate::tasks::Issue],
    repo: &str,
    loading: bool,
    error: Option<&str>,
) {
    let visible = issues.len().min(10);
    let selected = selected.min(issues.len().saturating_sub(1));
    let start = if issues.len() <= visible {
        0
    } else {
        selected
            .saturating_sub(visible / 2)
            .min(issues.len() - visible)
    };
    let repo = crate::sanitize::sanitize_terminal_text(repo);
    let mut lines: Vec<Line> = vec![Line::styled(
        format!(
            "issues · {} · {} open · ↑↓ select · enter start · esc close",
            if repo.is_empty() {
                "origin"
            } else {
                repo.as_ref()
            },
            issues.len()
        ),
        Style::default().fg(COLORS.muted),
    )];
    if loading {
        lines.push(Line::styled(
            "loading open issues…",
            Style::default().fg(COLORS.muted),
        ));
    }
    if let Some(error) = error {
        lines.push(Line::styled(
            crate::sanitize::sanitize_terminal_text(error).into_owned(),
            Style::default().fg(COLORS.warning),
        ));
    }
    if !loading && error.is_none() && issues.is_empty() {
        lines.push(Line::styled(
            "no open issues",
            Style::default().fg(COLORS.muted),
        ));
    }
    for (index, issue) in issues.iter().enumerate().skip(start).take(visible) {
        let cursor = if index == selected { "❯" } else { " " };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let title = crate::sanitize::sanitize_terminal_text(&issue.title);
        lines.push(Line::styled(
            format!(
                "{cursor} #{:<4} {}{}",
                issue.number,
                title,
                issue.label_summary()
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_files_picker(frame: &mut ratatui::Frame, area: Rect, view: FilesPickerView<'_>) {
    let FilesPickerView {
        entries,
        filtered,
        selected,
        query,
        base_query,
        line,
        include_ignored,
        truncated,
        loading,
        spinner,
    } = view;
    let base_query = crate::sanitize::sanitize_terminal_text(base_query);
    let base_query = base_query.as_ref();
    let (filter, _) = split_line_target(query);
    let filter = crate::sanitize::sanitize_terminal_text(&filter);
    let filter = filter.as_ref();
    let highlight = if filter.is_empty() {
        base_query.trim()
    } else {
        filter
    };
    let filter_label = if filter.is_empty() {
        String::new()
    } else {
        format!(" · filter \"{filter}\"")
    };
    let mode = if include_ignored { " --ignored" } else { "" };
    let warning = "ignored files included · build output and secrets such as .env can appear";
    if loading {
        let spinner = SPINNER_FRAMES[spinner % SPINNER_FRAMES.len()];
        let line_label = line
            .map(|line| format!(" · line {line}"))
            .unwrap_or_default();
        let heading = if base_query.is_empty() {
            format!("files{mode}{filter_label}{line_label} · loading {spinner}")
        } else {
            format!("files{mode} matching \"{base_query}\"{filter_label}{line_label} · loading {spinner}")
        };
        let mut lines = vec![
            Line::styled(heading, Style::default().fg(COLORS.muted)),
            Line::styled(
                "scanning the project directory · esc closes",
                Style::default().fg(COLORS.muted),
            ),
        ];
        if include_ignored {
            lines.push(Line::styled(warning, Style::default().fg(COLORS.warning)));
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(COLORS.border));
        frame.render_widget(Paragraph::new(lines).block(block), area);
        return;
    }
    let scope = if base_query.is_empty() {
        format!("files{mode}")
    } else {
        format!("files{mode} matching \"{base_query}\"")
    };
    let count = if filtered.is_empty() && !filter.is_empty() {
        "no matches".to_string()
    } else {
        filtered.len().to_string()
    };
    let action = if filter.is_empty() {
        "enter insert · ctrl+o open · esc close"
    } else {
        "enter insert · ctrl+o open · esc clears"
    };
    let line_label = line
        .map(|line| format!(" · line {line}"))
        .unwrap_or_default();
    let heading = format!("{scope}{filter_label}{line_label} · {count} · {action}");
    let mut lines: Vec<Line> = vec![Line::styled(heading, Style::default().fg(COLORS.muted))];
    if include_ignored {
        lines.push(Line::styled(warning, Style::default().fg(COLORS.warning)));
    }
    let visible = 8;
    if filtered.is_empty() {
        let empty = if truncated {
            "no matches in the loaded inventory"
        } else {
            "no files match"
        };
        lines.push(Line::styled(empty, Style::default().fg(COLORS.muted)));
    } else {
        let start = if filtered.len() <= visible {
            0
        } else {
            selected
                .saturating_sub(visible - 1)
                .min(filtered.len() - visible)
        };
        for (offset, index) in filtered.iter().skip(start).take(visible).enumerate() {
            let position = start + offset;
            let style = if position == selected {
                Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(COLORS.muted)
            };
            let cursor = if position == selected { "❯" } else { " " };
            let path = crate::sanitize::sanitize_terminal_text(&entries[*index]).into_owned();
            lines.push(file_row(cursor, &path, highlight, style));
        }
    }
    let hint = if truncated {
        let rerun = if include_ignored {
            "/files --ignored <query>"
        } else {
            "/files <query>"
        };
        format!("inventory capped at 20,001 · rerun {rerun} to search the full tree")
    } else if filter.is_empty() {
        "type to filter · esc close".to_string()
    } else {
        "type to narrow · backspace edits · esc clears".to_string()
    };
    lines.push(Line::styled(hint, Style::default().fg(COLORS.muted)));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn file_row(cursor: &str, path: &str, filter: &str, style: Style) -> Line<'static> {
    let marks = crate::files::match_positions(path, filter);
    let highlight = Style::default()
        .fg(COLORS.accent)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let mut spans = vec![Span::styled(format!("{cursor} "), style)];
    let mut run = String::new();
    let mut run_marked = false;
    for (position, character) in path.chars().enumerate() {
        let marked = marks.binary_search(&position).is_ok();
        if marked != run_marked && !run.is_empty() {
            let style = if run_marked { highlight } else { style };
            spans.push(Span::styled(std::mem::take(&mut run), style));
            run_marked = marked;
        } else if run.is_empty() {
            run_marked = marked;
        }
        run.push(character);
    }
    if !run.is_empty() {
        let style = if run_marked { highlight } else { style };
        spans.push(Span::styled(run, style));
    }
    Line::from(spans)
}

fn draw_inbox_picker(frame: &mut ratatui::Frame, area: Rect, items: &[InboxItem], selected: usize) {
    let mut lines: Vec<Line> = vec![Line::styled(
        "inbox · enter open · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, item) in items.iter().take(8).enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        let id: String = item.thread_id.chars().take(8).collect();
        lines.push(Line::styled(
            format!(
                "❯ {id}  {}  [{}]  {}",
                item.title,
                item.status,
                item.reasons.join(" · ")
            ),
            style,
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_checkpoint_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    checkpoints: &[(i64, String)],
    selected: usize,
) {
    let mut lines: Vec<Line> = vec![Line::styled(
        "checkpoints · enter diff · esc close",
        Style::default().fg(COLORS.muted),
    )];
    for (index, (turn, _)) in checkpoints.iter().take(8).enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ turn {turn}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_transcript(frame: &mut ratatui::Frame, state: &TuiState, area: Rect, spinner_frame: usize) {
    if let Some(diff) = &state.diff_output {
        hide_transcript_view(state);
        let rendered = state
            .diff_cache
            .borrow_mut()
            .render(diff, area.width.saturating_sub(2) as usize);
        let lines: Vec<Line> = std::iter::once(Line::styled(
            "diff · /clear to close",
            Style::default().fg(COLORS.muted),
        ))
        .chain(rendered.iter().cloned())
        .collect();
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    let banner = state.banner_lines();
    if state.history.is_empty()
        && !state.running
        && state.streaming_text.is_empty()
        && !state.orchestration_pending
        && area.height >= 12
    {
        hide_transcript_view(state);
        let banner_height = (banner.len() as u16).min(area.height);
        let banner_area = Rect {
            height: banner_height,
            ..area
        };
        frame.render_widget(Paragraph::new(banner.clone()), banner_area);
        let remaining = Rect {
            y: area.y + banner_height,
            height: area.height.saturating_sub(banner_height),
            ..area
        };
        let logo_height = LOGO_ROWS.len() as u16 + 2;
        if remaining.height >= logo_height {
            let top = remaining.height.saturating_sub(logo_height) / 2;
            let logo_area = Rect {
                y: remaining.y + top,
                height: logo_height,
                ..remaining
            };
            let lines: Vec<Line> = LOGO_ROWS
                .iter()
                .map(|row| Line::styled(*row, Style::default().fg(COLORS.accent)))
                .chain([Line::styled(
                    "one thread · every harness · pass the baton",
                    Style::default().fg(COLORS.muted),
                )])
                .collect();
            frame.render_widget(
                Paragraph::new(lines).alignment(ratatui::layout::Alignment::Center),
                logo_area,
            );
        }
        return;
    }

    // Pre-wrap all text at the actual terminal width so line counts are exact
    let width = area.width as usize;
    let wrap = |text: &str| -> Vec<String> {
        let text = crate::sanitize::sanitize_terminal_text(text);
        text.split('\n')
            .flat_map(|line| {
                if line.is_empty() {
                    vec![String::new()]
                } else {
                    let mut wrapped = Vec::new();
                    let mut current = String::new();
                    for ch in line.chars() {
                        if current.chars().count() >= width.saturating_sub(2) {
                            wrapped.push(current.clone());
                            current.clear();
                        }
                        current.push(ch);
                    }
                    if !current.is_empty() || wrapped.is_empty() {
                        wrapped.push(current);
                    }
                    wrapped
                }
            })
            .collect()
    };

    // Build all terminal lines (each element = exactly 1 rendered row).
    // The banner scrolls with the conversation, like Codex and Claude Code.
    let mut all_lines: Vec<Line> = banner;
    for message in &state.history {
        if message.role == "tool" {
            let style = if message.text.starts_with("✗") {
                COLORS.error
            } else if message.text.starts_with("✓") {
                COLORS.success
            } else {
                COLORS.muted
            };
            for line in wrap(&message.text) {
                all_lines.push(Line::styled(line, Style::default().fg(style)));
            }
            continue;
        }
        if message.role == "orchestration" {
            let style = if message.text.starts_with("goal") {
                Style::default()
                    .fg(COLORS.secondary)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(COLORS.muted)
            };
            for line in wrap(&message.text) {
                all_lines.push(Line::styled(line, style));
            }
            all_lines.push(Line::from(vec![Span::raw(" ")]));
            continue;
        }
        if message.role == "diff" {
            let rendered = state
                .diff_cache
                .borrow_mut()
                .render(&message.text, width.saturating_sub(2));
            all_lines.extend(rendered.iter().cloned());
            all_lines.push(Line::from(vec![Span::raw(" ")]));
            continue;
        }
        if message.role == "user" {
            for line in wrap(&message.text) {
                all_lines.push(Line::styled(
                    line,
                    Style::default().fg(COLORS.text).bg(COLORS.user_bg),
                ));
            }
        } else {
            all_lines.push(Line::styled(
                format!(
                    "{} · {}",
                    message.provider.as_deref().unwrap_or("?"),
                    message.model.as_deref().unwrap_or("?")
                ),
                Style::default().fg(COLORS.muted),
            ));
            let sanitized = crate::sanitize::sanitize_terminal_text(&message.text);
            let rendered = state
                .markdown_cache
                .borrow_mut()
                .render(&sanitized, width.saturating_sub(2));
            all_lines.extend(rendered.iter().cloned());
        }
        all_lines.push(Line::from(vec![Span::raw(" ")]));
    }

    // Live turn activity flows right after the newest message, in the
    // transcript itself rather than a separate panel above the composer.
    let mut live_lines = 0usize;
    let spinner = SPINNER_FRAMES[spinner_frame];
    if state.running && state.tool_lines.is_empty() && state.streaming_text.is_empty() {
        if let Some(provider) = state.queued_provider {
            all_lines.push(Line::from(vec![
                Span::styled("·", Style::default().fg(COLORS.muted)),
                Span::raw(" "),
                Span::styled(
                    format!("Queued for {provider}"),
                    Style::default().fg(COLORS.muted),
                ),
            ]));
        } else {
            all_lines.push(Line::from(vec![
                Span::styled(spinner, Style::default().fg(COLORS.accent)),
                Span::raw(" "),
                Span::styled("Thinking", Style::default().fg(COLORS.accent)),
            ]));
        }
        live_lines += 1;
    }
    for tool_line in &state.tool_lines {
        let line = match tool_line.status {
            ToolStatus::Running => Line::from(vec![
                Span::styled(spinner, Style::default().fg(COLORS.accent)),
                Span::raw(" "),
                Span::styled(tool_line.label.clone(), Style::default().fg(COLORS.accent)),
            ]),
            ToolStatus::Done => Line::styled(
                format!("✓ {}", tool_line.label),
                Style::default().fg(COLORS.success),
            ),
            ToolStatus::Failed => Line::styled(
                format!("✗ {}", tool_line.label),
                Style::default().fg(COLORS.error),
            ),
        };
        all_lines.push(line);
        live_lines += 1;
    }
    if !state.streaming_text.is_empty() {
        let markdown_lines = markdown::render(&state.streaming_text, width.saturating_sub(2));
        live_lines += markdown_lines.len();
        all_lines.extend(markdown_lines);
    }
    if state.orchestration_pending {
        all_lines.push(Line::from(vec![
            Span::styled(spinner, Style::default().fg(COLORS.secondary)),
            Span::raw(" "),
            Span::styled(
                if state.orchestration_cancelling {
                    "Cancelling orchestration"
                } else {
                    "Orchestrating"
                },
                Style::default().fg(if state.orchestration_cancelling {
                    COLORS.warning
                } else {
                    COLORS.secondary
                }),
            ),
        ]));
        live_lines += 1;
        for worker in &state.orchestration_workers {
            let (marker, color) = if worker.status.starts_with("completed") {
                ("✓", COLORS.success)
            } else if worker.status == "needs_input" {
                ("?", COLORS.warning)
            } else if worker.status == "cancelled" {
                ("⊘", COLORS.warning)
            } else if worker.status == "failed" {
                ("✗", COLORS.error)
            } else if worker.status == "running" {
                (spinner, COLORS.accent)
            } else {
                ("·", COLORS.muted)
            };
            let model = if worker.model.is_empty() {
                worker.provider.to_string()
            } else {
                format!("{}/{}", worker.provider, worker.model)
            };
            let error = worker
                .error
                .as_deref()
                .map(|error| format!(" · {error}"))
                .unwrap_or_default();
            all_lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(marker, Style::default().fg(color)),
                Span::raw(" "),
                Span::styled(
                    format!(
                        "[{}] {} · {} · {}{}",
                        worker.index, worker.title, model, worker.status, error
                    ),
                    Style::default().fg(color),
                ),
            ]));
            live_lines += 1;
        }
    }
    if live_lines > 0 {
        all_lines.push(Line::from(vec![Span::raw(" ")]));
    }

    let total = all_lines.len();
    let viewport = area.height as usize;
    let previous_total = state.transcript_total.replace(total);
    if previous_total != total {
        state.transcript_selection.set(None);
        state.transcript_anchor.set(None);
    }
    if let Some((mut selection_start, mut selection_end)) = state.transcript_selection.get() {
        if selection_start > selection_end {
            std::mem::swap(&mut selection_start, &mut selection_end);
        }
        if total > 0 {
            let last_line = total - 1;
            selection_start.line = selection_start.line.min(last_line);
            selection_end.line = selection_end.line.min(last_line);
            for (line_index, line) in all_lines
                .iter_mut()
                .enumerate()
                .take(selection_end.line.saturating_add(1))
                .skip(selection_start.line)
            {
                let line_length = line
                    .spans
                    .iter()
                    .map(|span| span.content.chars().count())
                    .sum::<usize>();
                let from = if line_index == selection_start.line {
                    selection_start.column.min(line_length)
                } else {
                    0
                };
                let to = if line_index == selection_end.line {
                    selection_end.column.min(line_length)
                } else {
                    line_length
                };
                tint_line_range(line, from, to, COLORS.selection_bg);
            }
        }
    }
    let plain: Vec<String> = all_lines.iter().map(line_plain_text).collect();

    if total <= viewport {
        *state.transcript_view.borrow_mut() = Some(TranscriptViewport {
            area,
            content_top: area.y,
            content_start: 0,
            content_rows: total,
            total,
            plain,
        });
        frame.render_widget(Paragraph::new(all_lines), area);
        return;
    }

    // Content is taller than viewport - compute which lines to show.
    let scroll_offset = state.scroll_offset.min(total.saturating_sub(1));
    let (start, visible) = if scroll_offset == 0 {
        // Bottom-sticky: show the LAST viewport lines.
        let start = total.saturating_sub(viewport);
        (start, all_lines[start..].to_vec())
    } else {
        // Scrolled up by scroll_offset lines from the bottom.
        let end = total.saturating_sub(scroll_offset);
        let start = end.saturating_sub(viewport);
        (start, all_lines[start..end].to_vec())
    };

    // Add scroll indicator as the first line if scrolled.
    let mut render_lines = Vec::new();
    let (content_start, content_rows) = if scroll_offset > 0 {
        render_lines.push(Line::styled(
            format!("↑ {scroll_offset} lines above · ↓ or End for bottom"),
            Style::default().fg(COLORS.muted),
        ));
        let content = visible[1.min(visible.len())..].to_vec();
        let rows = content.len();
        render_lines.extend(content);
        (start + 1, rows)
    } else {
        let rows = visible.len();
        render_lines = visible;
        (start, rows)
    };
    *state.transcript_view.borrow_mut() = Some(TranscriptViewport {
        area,
        content_top: if scroll_offset > 0 {
            area.y.saturating_add(1)
        } else {
            area.y
        },
        content_start,
        content_rows,
        total,
        plain,
    });
    frame.render_widget(Paragraph::new(render_lines), area);
}

fn draw_approval(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    approval: &ApprovalState,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.warning))
        .border_style(Style::default().fg(COLORS.border));
    let target = if approval.thread_id == state.thread.id {
        String::new()
    } else {
        format!(
            " for thread {} ",
            &approval.thread_id[..approval.thread_id.len().min(8)]
        )
    };
    let lines = vec![
        Line::styled(
            format!("approval needed{target}: {}", approval.summary),
            Style::default().fg(COLORS.warning),
        ),
        Line::styled(
            "[y] allow once · [a] allow for session · [n] deny",
            Style::default().fg(COLORS.muted),
        ),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

fn draw_rewind_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    selected: usize,
    native: bool,
) {
    let user_messages: Vec<(&i64, &String)> = state
        .history
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| (&message.turn, &message.text))
        .collect();
    let newest_first: Vec<&(&i64, &String)> = user_messages.iter().rev().collect();
    let mut lines: Vec<Line> = vec![Line::styled(
        if native {
            "rewind to message · native history · enter select · esc cancel"
        } else {
            "rewind to message · enter select · esc cancel"
        },
        Style::default().fg(COLORS.muted),
    )];
    for (index, (turn, text)) in newest_first.iter().take(8).enumerate() {
        let summary: String = text.lines().next().unwrap_or("").chars().take(60).collect();
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(format!("❯ turn {turn}: {summary}"), style));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_retry_picker(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    choices: &[RetryChoice],
    selected: usize,
) {
    let window_start = if choices.len() <= 6 {
        0
    } else {
        selected
            .saturating_sub(5)
            .min(choices.len().saturating_sub(6))
    };
    let current_provider = choices
        .first()
        .map(|choice| choice.current_provider.as_str().to_string())
        .unwrap_or_else(|| state.thread.current_provider.to_string());
    let current_model = choices
        .first()
        .map(|choice| choice.effective_model.clone())
        .unwrap_or_else(|| "harness default".to_string());
    let permission_mode = choices
        .first()
        .map(|choice| choice.permission_mode)
        .unwrap_or(state.permission_mode);
    let mut lines = vec![
        Line::styled(
            format!(
                "retry one turn · enter confirms · {}/{} · esc cancel",
                selected.saturating_add(1).min(choices.len()),
                choices.len()
            ),
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            format!("current mode {permission_mode} · {current_provider}/{current_model}"),
            Style::default().fg(COLORS.muted),
        ),
    ];
    for (index, choice) in choices.iter().enumerate().skip(window_start).take(6) {
        let preview = retry_preview(&choice.prompt_preview, 72);
        let context = if !choice.same_provider {
            format!("switch to {} to retry", choice.provider)
        } else if let Some(covered) = choice.session_covered_turn {
            format!("session through turn {covered}")
        } else {
            "no session; prompt only".to_string()
        };
        let style = if index == selected {
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(COLORS.muted)
        };
        lines.push(Line::styled(
            format!(
                "❯ turn {} {} · {}/{} · {context} · {preview}",
                choice.turn,
                choice.phase.as_str(),
                choice.provider,
                choice.model.as_deref().unwrap_or("harness default")
            ),
            style,
        ));
    }
    if let Some(choice) = choices.get(selected) {
        let prompt = retry_preview(&choice.prompt_preview, 240);
        lines.push(Line::from(""));
        lines.push(Line::styled(
            format!("selected prompt ({} chars): {prompt}", choice.prompt_len),
            Style::default().fg(COLORS.text),
        ));
        if let Some(error) = choice.error_preview.as_deref() {
            let error = retry_preview(error, 160);
            lines.push(Line::styled(
                format!("error: {error}"),
                Style::default().fg(COLORS.warning),
            ));
        }
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_handoff_preview(frame: &mut ratatui::Frame, area: Rect, pending: &HandoffPrompt) {
    let mut lines = vec![
        Line::styled(
            format!(
                "handoff preview · {} unseen turn(s) go to {} · enter send · n no handoff · esc cancel",
                pending.unseen, pending.provider
            ),
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            "the payload below is redacted of configured keys",
            Style::default().fg(COLORS.muted),
        ),
        Line::from(""),
    ];
    for line in pending.payload.lines().take(9) {
        lines.push(Line::styled(
            line.to_string(),
            Style::default().fg(COLORS.text),
        ));
    }
    lines.push(Line::styled(
        format!("... {} bytes total", pending.payload.len()),
        Style::default().fg(COLORS.muted),
    ));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.accent));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_orchestration_preview(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &TuiState,
    preview: &OrchestrationPreview,
) {
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let mut lines = vec![
        Line::styled(
            "plan preview · enter run · esc edit",
            Style::default()
                .fg(COLORS.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            format!("goal: {}", preview.goal),
            Style::default().fg(COLORS.text),
        ),
        Line::styled(
            format!(
                "coordinator: {}/{}",
                preview.coordinator, preview.coordinator_model
            ),
            Style::default().fg(COLORS.muted),
        ),
    ];
    if preview.dirty_source {
        lines.push(Line::styled(
            "warning: source is dirty; workers receive a snapshot",
            Style::default().fg(COLORS.warning),
        ));
    }
    if let Some(summary) = &preview.plan.summary {
        lines.push(Line::styled(
            format!("summary: {summary}"),
            Style::default().fg(COLORS.muted),
        ));
    }
    lines.push(Line::styled(
        format!("workers: {}", preview.plan.tasks.len()),
        Style::default().fg(COLORS.text),
    ));
    for (index, task) in preview.plan.tasks.iter().enumerate().take(8) {
        let provider = ProviderId::parse(task.provider.trim()).unwrap_or(ProviderId::Codex);
        let effective_model = task
            .model
            .clone()
            .unwrap_or_else(|| resolved.for_provider(provider).model.clone());
        lines.push(Line::styled(
            format!(
                "  [{}] {} · {}/{}{}",
                index + 1,
                task.title,
                provider,
                effective_model,
                task.effort
                    .as_deref()
                    .map(|effort| format!("@{effort}"))
                    .unwrap_or_default()
            ),
            Style::default().fg(COLORS.text),
        ));
        if let Some(first) = task.prompt.lines().next() {
            let prompt: String = first.chars().take(120).collect();
            lines.push(Line::styled(
                format!("      {prompt}"),
                Style::default().fg(COLORS.muted),
            ));
        }
    }
    if preview.plan.tasks.len() > 8 {
        lines.push(Line::styled(
            format!("  ... and {} more", preview.plan.tasks.len() - 8),
            Style::default().fg(COLORS.muted),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.border));
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

fn draw_dirty_confirm(frame: &mut ratatui::Frame, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.warning));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = vec![
        Line::styled(
            "source checkout has uncommitted changes",
            Style::default()
                .fg(COLORS.warning)
                .add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            "workers receive a snapshot; commits keep only worker-touched files",
            Style::default().fg(COLORS.muted),
        ),
        Line::styled(
            "enter: orchestrate with snapshot · s: run single harness · esc: cancel and edit",
            Style::default().fg(COLORS.muted),
        ),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_code_confirm(frame: &mut ratatui::Frame, area: Rect, turn: i64) {
    let lines = vec![
        Line::styled(
            format!("restore working tree to the end of turn {}?", turn - 1),
            Style::default().fg(COLORS.warning),
        ),
        Line::styled(
            "[y] restore code · [n] conversation only",
            Style::default().fg(COLORS.muted),
        ),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLORS.warning));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// One line that explains what Enter will do right now. Shown only when the
/// answer is not the default submit, so the composer stays quiet when idle.
fn composer_hint(state: &TuiState) -> Option<String> {
    if state.running {
        Some("enter steers the live turn · esc interrupts · shift+enter adds a newline".to_string())
    } else if state.orchestration_pending {
        Some("orchestration running · enter queues your message for after the run".to_string())
    } else if !state.queued_messages.is_empty() {
        Some(format!(
            "enter sends the next queued message ({} waiting) · shift+enter adds a newline",
            state.queued_messages.len()
        ))
    } else if !state.input.starts_with('/')
        && file_reference_token(&state.input, state.input_cursor).is_some()
    {
        if state.file_ref.loading {
            return Some("loading project files for this @ mention".to_string());
        }
        state
            .file_ref
            .error
            .as_ref()
            .map(|error| format!("file index unavailable: {error}"))
    } else if let Some(usage) = command_usage(&state.input) {
        let suffix = if suggestions_for(state).is_empty() {
            "enter runs it"
        } else {
            "tab or enter completes the selected choice"
        };
        Some(format!("/{usage} · {suffix}"))
    } else {
        None
    }
}

fn draw_composer(
    frame: &mut ratatui::Frame,
    state: &TuiState,
    area: Rect,
    suggestions: &[CommandSuggestion],
) {
    let mut rows: Vec<Line> = Vec::new();
    if !suggestions.is_empty() {
        let clamped = state.suggestion_index.min(suggestions.len() - 1);
        let visible_count = 6.min(suggestions.len());

        // Scroll the window to keep the selection visible
        let start = if clamped < visible_count {
            0
        } else {
            clamped - visible_count + 1
        }
        .min(suggestions.len().saturating_sub(visible_count));

        let end = (start + visible_count).min(suggestions.len());

        for (index, suggestion) in suggestions[start..end].iter().enumerate() {
            let actual_index = start + index;
            let style = if actual_index == clamped {
                Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(COLORS.muted)
            };
            rows.push(Line::styled(
                format!("❯ {:<36} {}", suggestion.insert, suggestion.description),
                style,
            ));
        }
        let position = format!("{}/{}", clamped + 1, suggestions.len());
        rows.push(Line::styled(
            format!("↑↓ select ({position}) · tab/enter complete · esc dismiss"),
            Style::default().fg(COLORS.muted),
        ));
        rows.push(Line::from(""));
    }
    let input_row_index = rows.len();
    let input_width = area.width.saturating_sub(2).max(10) as usize;
    let chars: Vec<char> = state.input.chars().collect();
    let line_count = state.input.split('\n').count().max(1);
    let (cursor_line, cursor_column) = state.cursor_line_column();
    let visible_count = line_count.min(8);
    let first_line = if line_count > visible_count {
        cursor_line
            .saturating_sub(visible_count.saturating_sub(1))
            .min(line_count - visible_count)
    } else {
        0
    };
    let mut layout: Vec<InputRow> = Vec::new();
    let mut line_char_start = 0usize;
    for line_index in 0..line_count {
        let line_end = chars[line_char_start..]
            .iter()
            .position(|character| *character == '\n')
            .map(|offset| line_char_start + offset)
            .unwrap_or(chars.len());
        if line_index >= first_line && line_index < first_line + visible_count {
            let line_len = line_end - line_char_start;
            let scroll = if line_index == cursor_line {
                cursor_column.saturating_sub(input_width.saturating_sub(1))
            } else {
                0
            };
            let start = line_char_start + scroll.min(line_len);
            let end = (start + input_width).min(line_end);
            let mut spans: Vec<Span> = Vec::new();
            if state.input.is_empty() && line_index == 0 {
                let placeholder = if state.thread.session_mode == SessionMode::Orchestrate {
                    "Ask anything; baton will split the work across harnesses"
                } else {
                    "Ask anything..."
                };
                spans.push(Span::styled(placeholder, Style::default().fg(COLORS.muted)));
            } else {
                for absolute in start..end {
                    let mut style = Style::default().fg(COLORS.text);
                    if let Some((selection_start, selection_end)) = state.selection {
                        if selection_end > selection_start
                            && absolute >= selection_start
                            && absolute < selection_end
                        {
                            style = style.fg(Color::Black).bg(COLORS.accent);
                        }
                    }
                    if absolute == state.input_cursor && state.selection.is_none() {
                        style = style.fg(Color::Black).bg(COLORS.accent);
                    }
                    spans.push(Span::styled(chars[absolute].to_string(), style));
                }
                if state.input_cursor == line_end
                    && line_index == cursor_line
                    && state.selection.is_none()
                {
                    spans.push(Span::styled(
                        " ",
                        Style::default().fg(Color::Black).bg(COLORS.accent),
                    ));
                }
            }
            if spans.is_empty() {
                spans.push(Span::raw(""));
            }
            rows.push(Line::from(spans));
            layout.push(InputRow {
                screen_y: area.y + 1 + (input_row_index + (line_index - first_line)) as u16,
                screen_x_start: area.x + 1,
                char_start: line_char_start,
                line_len,
                scroll,
            });
        }
        if line_end >= chars.len() {
            break;
        }
        line_char_start = line_end + 1;
    }
    if let Some(first) = layout.first() {
        state
            .input_origin
            .set((first.screen_x_start, first.screen_y));
    }
    state.input_layout.replace(layout);
    let resolved = resolve_config(&state.home, std::path::Path::new(&state.thread.cwd));
    let provider_config = resolved.for_provider(state.thread.current_provider);
    let effective_model = state
        .thread
        .current_model
        .clone()
        .unwrap_or_else(|| provider_config.model.clone());
    rows.push(Line::from(vec![
        Span::styled(
            state.thread.current_provider.to_string(),
            Style::default().fg(COLORS.secondary),
        ),
        Span::styled(
            format!(
                " · {effective_model} · {} · mode {}{}",
                describe_auth(provider_config),
                effective_permission_mode(state.permission_mode, provider_config.permission_mode),
                state
                    .thread
                    .reasoning_effort
                    .as_deref()
                    .map(|effort| format!(" · effort {effort}"))
                    .unwrap_or_default()
            ),
            Style::default().fg(COLORS.muted),
        ),
    ]));
    if let Some(hint) = composer_hint(state) {
        rows.push(Line::styled(hint, Style::default().fg(COLORS.accent)));
    }
    let border_color = if state.running {
        COLORS.border
    } else {
        COLORS.accent
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    let composer_area = Rect {
        height: (rows.len() as u16 + 2).min(area.height),
        ..area
    };
    frame.render_widget(Paragraph::new(rows).block(block), composer_area);
}

fn draw_status(frame: &mut ratatui::Frame, state: &TuiState, area: Rect) {
    let left = if state.esc_primed {
        Line::styled(
            "esc again to edit previous message",
            Style::default().fg(COLORS.muted),
        )
    } else {
        let home = std::env::var("HOME").unwrap_or_default();
        let location = state.thread.cwd.replace(&home, "~");
        let location = match &state.branch_label {
            Some(branch) => format!("{location}:{branch}"),
            None => location,
        };
        let (mode_label, mode_color) = match state.thread.session_mode {
            SessionMode::Orchestrate => ("orchestrate".to_string(), COLORS.secondary),
            SessionMode::Single => (state.thread.current_provider.to_string(), COLORS.muted),
        };
        Line::from(vec![
            Span::styled(
                mode_label,
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {location} · {}", state.thread.title),
                Style::default().fg(COLORS.muted),
            ),
        ])
    };

    let usage_rows = state.store_rows();
    let totals = usage_rows.map(|rows| sum_usage(&rows));
    let (cache_badge, cache_color, total_input) = match totals {
        Some(totals) => {
            let rate = cache_hit_rate(&totals.total_usage());
            let badge = match rate {
                None => "cache n/a".to_string(),
                Some(rate) => format!("cache {:.0}%", rate * 100.0),
            };
            let color = match rate {
                None => COLORS.muted,
                Some(rate) if rate >= 0.7 => COLORS.success,
                Some(rate) if rate >= 0.4 => COLORS.warning,
                Some(_) => COLORS.error,
            };
            (
                badge,
                color,
                totals.input_tokens + totals.cache_read_tokens + totals.cache_creation_tokens,
            )
        }
        None => ("cache n/a".to_string(), COLORS.muted, 0),
    };

    let right = Line::from(vec![
        Span::styled(cache_badge, Style::default().fg(cache_color)),
        Span::styled(
            format!(" · {} in", format_token_count(total_input)),
            Style::default().fg(COLORS.muted),
        ),
    ]);

    let chunks =
        Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)]).split(area);
    frame.render_widget(Paragraph::new(left), chunks[0]);
    frame.render_widget(
        Paragraph::new(right).alignment(ratatui::layout::Alignment::Right),
        chunks[1],
    );
}

impl TuiState {
    fn persist_thread_state(&self, store: &Arc<Mutex<BatonStore>>) {
        let guard = store.lock().unwrap();
        if guard.get_thread(&self.thread.id).ok().flatten().is_none() {
            return;
        }
        let _ = guard.set_thread_permission_mode(&self.thread.id, self.permission_mode);
        let _ = guard.set_thread_goal(&self.thread.id, self.goal.as_deref(), self.goal_paused);
    }

    fn apply_permission_mode(&mut self, store: &Arc<Mutex<BatonStore>>, mode: PermissionMode) {
        self.permission_mode = mode;
        self.thread.permission_mode = mode;
        self.persist_thread_state(store);
    }

    fn banner_lines(&self) -> Vec<Line<'static>> {
        let provider = self.thread.current_provider;
        let key = format!(
            "{}|{:?}|{}|{}|{}|{:?}",
            self.thread.cwd,
            self.thread.session_mode,
            provider,
            self.thread.current_model.as_deref().unwrap_or(""),
            self.thread.reasoning_effort.as_deref().unwrap_or(""),
            self.permission_mode,
        );
        if let Some((cached_key, lines)) = &*self.banner_cache.borrow() {
            if cached_key == &key {
                return lines.clone();
            }
        }
        let resolved = resolve_config(&self.home, std::path::Path::new(&self.thread.cwd));
        let model = self
            .thread
            .current_model
            .clone()
            .unwrap_or_else(|| resolved.for_provider(provider).model.clone());
        let provider_config = resolved.for_provider(provider);
        let home = std::env::var("HOME").unwrap_or_default();
        let cwd = if !home.is_empty() && self.thread.cwd.starts_with(&home) {
            self.thread.cwd.replacen(&home, "~", 1)
        } else {
            self.thread.cwd.clone()
        };
        let mode = match self.thread.session_mode {
            SessionMode::Orchestrate => "orchestrate",
            SessionMode::Single => "single",
        };
        let permission_mode =
            effective_permission_mode(self.permission_mode, provider_config.permission_mode);
        let (permission, permission_color) = match permission_mode {
            PermissionMode::Default => ("default", COLORS.muted),
            PermissionMode::AcceptEdits => ("auto-accept edits", COLORS.secondary),
            PermissionMode::BypassPermissions => ("YOLO mode", COLORS.warning),
            PermissionMode::Plan => ("plan mode", COLORS.secondary),
        };
        let auth = describe_auth(&provider_config);
        let auth_color = if auth.contains("MISSING") {
            COLORS.warning
        } else {
            COLORS.muted
        };
        let mut lines = vec![
            Line::from(vec![
                Span::styled(
                    ">_ baton",
                    Style::default()
                        .fg(COLORS.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" v{}", env!("CARGO_PKG_VERSION")),
                    Style::default().fg(COLORS.muted),
                ),
                Span::styled(
                    "  one thread · every harness · pass the baton",
                    Style::default().fg(COLORS.muted),
                ),
            ]),
            Line::styled(format!("   {cwd}"), Style::default().fg(COLORS.muted)),
            Line::from(vec![
                Span::raw("   "),
                Span::styled(
                    mode,
                    Style::default()
                        .fg(COLORS.secondary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if self.thread.session_mode == SessionMode::Orchestrate {
                        " · thread "
                    } else {
                        " · "
                    },
                    Style::default().fg(COLORS.muted),
                ),
                Span::styled(
                    format!(
                        "{provider}/{model}{}",
                        self.thread
                            .reasoning_effort
                            .as_deref()
                            .map(|effort| format!("@{effort}"))
                            .unwrap_or_default()
                    ),
                    Style::default().fg(COLORS.text),
                ),
            ]),
            Line::from(vec![
                Span::raw("   "),
                Span::styled(
                    format!("permissions: {permission}"),
                    Style::default().fg(permission_color),
                ),
                Span::styled(
                    format!(" · billing: {auth}"),
                    Style::default().fg(auth_color),
                ),
            ]),
        ];
        if let Some(hint) = crate::doctor::missing_provider_hint(provider) {
            lines.push(Line::styled(
                format!("   {hint}"),
                Style::default().fg(COLORS.warning),
            ));
        }
        if provider == ProviderId::Claude
            && provider_config.mode == crate::config::AuthMode::Subscription
            && std::env::var("ANTHROPIC_API_KEY")
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
        {
            lines.push(Line::styled(
                "   warning: ANTHROPIC_API_KEY is set while billing is subscription; auth may be ambiguous",
                Style::default().fg(COLORS.warning),
            ));
        }
        lines.push(Line::raw(""));
        *self.banner_cache.borrow_mut() = Some((key, lines.clone()));
        lines
    }

    fn overlay_is_code_confirm(&self) -> bool {
        matches!(self.overlay, Overlay::CodeConfirm { .. })
    }

    fn set_session_mode(&mut self, store: &Arc<Mutex<BatonStore>>, mode: SessionMode) {
        self.thread.session_mode = mode;
        let guard = store.lock().unwrap();
        let _ = guard.set_thread_session_mode(&self.thread.id, mode);
    }

    fn set_goal_state(
        &mut self,
        store: &Arc<Mutex<BatonStore>>,
        goal: Option<String>,
        paused: bool,
    ) {
        self.goal = goal;
        self.goal_paused = paused;
        self.thread.goal = self.goal.clone();
        self.thread.goal_paused = paused;
        self.persist_thread_state(store);
    }

    fn set_input(&mut self, text: String) {
        self.input_cursor = text.chars().count();
        self.input = text;
        self.selection = None;
        self.selection_anchor = None;
    }

    fn replace_input_range(&mut self, start: usize, end: usize, text: &str) {
        let start_byte = char_to_byte(&self.input, start);
        let end_byte = char_to_byte(&self.input, end);
        self.input.replace_range(start_byte..end_byte, text);
        self.input_cursor = start + text.chars().count();
        self.selection = None;
        self.selection_anchor = None;
    }

    fn insert_input_char(&mut self, character: char) {
        let byte = char_to_byte(&self.input, self.input_cursor);
        self.input.insert(byte, character);
        self.input_cursor += 1;
    }

    /// Inserts pasted text at the caret as one edit. Newlines stay newlines so
    /// a paste never submits a partial prompt.
    fn insert_input_str(&mut self, text: &str) {
        let byte = char_to_byte(&self.input, self.input_cursor);
        self.input.insert_str(byte, text);
        self.input_cursor += text.chars().count();
        self.selection = None;
        self.selection_anchor = None;
    }

    fn backspace_input(&mut self) {
        if self.input_cursor == 0 {
            return;
        }
        let start = char_to_byte(&self.input, self.input_cursor - 1);
        let end = char_to_byte(&self.input, self.input_cursor);
        self.input.replace_range(start..end, "");
        self.input_cursor -= 1;
    }

    fn delete_input(&mut self) {
        let chars = self.input.chars().count();
        if self.input_cursor >= chars {
            return;
        }
        let start = char_to_byte(&self.input, self.input_cursor);
        let end = char_to_byte(&self.input, self.input_cursor + 1);
        self.input.replace_range(start..end, "");
    }

    fn cursor_line_bounds(&self) -> (usize, usize) {
        let chars: Vec<char> = self.input.chars().collect();
        let cursor = self.input_cursor.min(chars.len());
        let start = chars[..cursor]
            .iter()
            .rposition(|character| *character == '\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let end = chars[cursor..]
            .iter()
            .position(|character| *character == '\n')
            .map(|index| cursor + index)
            .unwrap_or(chars.len());
        (start, end)
    }

    fn cursor_line_column(&self) -> (usize, usize) {
        let chars: Vec<char> = self.input.chars().collect();
        let cursor = self.input_cursor.min(chars.len());
        let line = chars[..cursor]
            .iter()
            .filter(|character| **character == '\n')
            .count();
        let column = chars[..cursor]
            .iter()
            .rposition(|character| *character == '\n')
            .map(|index| cursor - index - 1)
            .unwrap_or(cursor);
        (line, column)
    }

    fn visible_input_lines(&self) -> usize {
        self.input.split('\n').count().clamp(1, 8)
    }

    fn store_rows(&self) -> Option<Vec<crate::store::UsageRow>> {
        self.store
            .lock()
            .unwrap()
            .list_usage(Some(&self.thread.id))
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    static EDITOR_ENV_LOCK: Mutex<()> = Mutex::new(());

    fn render_state(state: &TuiState, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, state, 0)).unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn wrap_text_rows_counts_display_width_not_characters() {
        assert_eq!(wrap_text_rows("abcdef", 3), vec!["abc", "def"]);
        assert_eq!(wrap_text_rows("abcd", 3), vec!["abc", "d"]);
        assert_eq!(wrap_text_rows("浙江大学", 4), vec!["浙江", "大学"]);
        assert_eq!(wrap_text_rows("浙江大学", 2), vec!["浙", "江", "大", "学"]);
        assert_eq!(wrap_text_rows("a浙b", 2), vec!["a", "浙", "b"]);
        assert_eq!(wrap_text_rows("", 4), vec![""]);
        assert_eq!(wrap_text_rows("x", 0), vec!["x"]);
    }

    fn buffer_lines(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer.get(x, y).symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    /// Provider switching refuses a harness that is not on PATH, which is
    /// correct in the product and wrong for a test host with no harnesses.
    /// Prepend stubs once for the whole test binary.
    fn ensure_fake_harnesses() {
        use std::os::unix::fs::PermissionsExt;
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let root =
                std::env::temp_dir().join(format!("baton-fake-harnesses-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            for provider in ProviderId::all() {
                let path = root.join(provider.binary_name());
                std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let editor = root.join("fake-editor");
            std::fs::write(&editor, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut dirs = vec![root];
            dirs.extend(std::env::split_paths(&path));
            std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
            std::env::set_var("VISUAL", editor);
            std::env::remove_var("EDITOR");
            // A runner has no clipboard, and the product's fallback is a
            // platform command. Pin it for the whole binary so copy assertions
            // test this code rather than the host.
            std::env::set_var("BATON_CLIPBOARD_COMMAND", "cat");
        });
    }

    fn test_state(
        home: &std::path::Path,
        store: &Arc<Mutex<BatonStore>>,
        history: Vec<MessageRow>,
    ) -> TuiState {
        ensure_fake_harnesses();
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.to_string_lossy().to_string(),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let queued_messages = store
            .lock()
            .unwrap()
            .list_queued_messages(&thread.id)
            .unwrap_or_default();
        let (files_picker_sender, files_picker_receiver) = std::sync::mpsc::channel();
        let (file_ref_sender, file_ref_receiver) = std::sync::mpsc::channel();
        let (issue_picker_sender, issue_picker_receiver) = std::sync::mpsc::channel();
        let (grep_picker_sender, grep_picker_receiver) = std::sync::mpsc::channel();
        TuiState {
            bell_enabled: crate::config::notifications(home).bell,
            bell: crate::notify::BellLimiter::new(),
            store: store.clone(),
            prompt_history: Vec::new(),
            prompt_history_index: None,
            queued_messages,
            goal: None,
            goal_paused: false,
            custom_commands: Vec::new(),
            home: home.to_path_buf(),
            memory_environment: crate::memory_files::MemoryEnvironment::for_test(
                home.join("claude"),
                home.join("codex"),
                home.to_path_buf(),
            ),
            thread,
            adapter_lifecycles: std::collections::HashMap::new(),
            history,
            input: String::new(),
            input_cursor: 0,
            input_layout: std::cell::RefCell::new(Vec::new()),
            suggestion_cache: std::cell::RefCell::new(None),
            git_pr_scroll_max: std::cell::Cell::new(0),
            running: false,
            queued_provider: None,
            streaming_text: String::new(),
            tool_lines: Vec::new(),
            live_subagents: Vec::new(),
            overlay: Overlay::None,
            approvals: Vec::new(),
            review: None,
            activity: None,
            multi: None,
            notice: None,
            diff_output: None,
            diff_cache: std::cell::RefCell::new(diff_render::DiffCache::default()),
            markdown_cache: std::cell::RefCell::new(markdown::MarkdownCache::default()),
            permission_mode: PermissionMode::Default,
            scroll_offset: 0,
            esc_primed: false,
            exit_armed: None,
            branch_label: None,
            quit: false,
            suggestion_index: 0,
            selection_anchor: None,
            selection: None,
            input_origin: std::cell::Cell::new((0, 0)),
            transcript_view: std::cell::RefCell::new(None),
            transcript_selection: std::cell::Cell::new(None),
            transcript_anchor: std::cell::Cell::new(None),
            transcript_total: std::cell::Cell::new(0),
            model_request_id: 0,
            banner_cache: std::cell::RefCell::new(None),
            orchestration_pending: false,
            orchestration_cancel: Arc::new(AtomicBool::new(false)),
            orchestration_cancelling: false,
            orchestration_workers: Vec::new(),
            orchestration_report: None,
            orchestration_scroll: 0,
            orchestration_selected: 0,
            orchestration_integrating: false,
            orchestration_confirm_integrate: false,
            orchestration_integrate_report: None,
            orchestration_shipping: false,
            orchestration_confirm_ship: false,
            orchestration_ship_report: None,
            orchestration_reviewing: false,
            orchestration_confirm_review: false,
            auto_review: false,
            orchestration_sender: std::sync::mpsc::channel().0,
            native_rewind_sender: std::sync::mpsc::channel().0,
            native_rewind_running: false,
            files_picker_sender,
            files_picker_receiver,
            files_picker_request: 0,
            files_picker_include_ignored: false,
            file_ref_sender,
            file_ref_receiver,
            file_ref: FileRefCache::default(),
            issue_picker_sender,
            issue_picker_receiver,
            issue_request: 0,
            pending_editor_open: None,
            grep_picker_sender,
            grep_picker_receiver,
            grep_picker_request: 0,
        }
    }

    fn finish_files_picker_load(state: &mut TuiState) {
        let event = state
            .files_picker_receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("files picker load");
        apply_files_picker_event(state, event);
    }

    fn finish_grep_picker_load(state: &mut TuiState) {
        let event = state
            .grep_picker_receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("grep picker load");
        apply_grep_picker_event(state, event);
    }

    fn history_message(thread_id: &str, index: usize) -> MessageRow {
        MessageRow {
            id: index as i64,
            thread_id: thread_id.to_string(),
            turn: index as i64,
            role: "user".to_string(),
            provider: None,
            model: None,
            text: format!("message {index:02}"),
            created_at: String::new(),
        }
    }

    #[test]
    fn slash_arguments_expose_choices_and_filter_by_prefix() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "/mode ".to_string();
        let modes = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert_eq!(
            modes,
            PERMISSION_MODE_VALUES
                .iter()
                .map(|mode| format!("/mode {mode}"))
                .collect::<Vec<_>>()
        );

        state.input = "/eff h".to_string();
        let efforts = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert_eq!(efforts, vec!["/effort high".to_string()]);

        state.input = "/files ".to_string();
        assert!(suggestions_for(&state).is_empty());
        state.input = "/grep ".to_string();
        assert!(suggestions_for(&state).is_empty());

        state.input = "/files --".to_string();
        let files = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert!(files.contains(&"/files --ignored".to_string()), "{files:?}");

        state.input = "/grep --".to_string();
        let grep = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        for flag in ["--case", "--case-sensitive", "--word", "--regex"] {
            assert!(
                grep.contains(&format!("/grep {flag}")),
                "missing {flag}: {grep:?}"
            );
        }
    }

    #[test]
    fn every_provider_has_slash_command_choices() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        for command in ["/switch ", "/auth ", "/multi "] {
            state.input = command.to_string();
            let rendered = suggestions_for(&state)
                .into_iter()
                .map(|suggestion| suggestion.insert)
                .collect::<Vec<_>>();
            for provider in PROVIDERS {
                assert!(
                    rendered
                        .iter()
                        .any(|value| value.contains(provider.as_str())),
                    "{command} must offer {provider}"
                );
            }
        }
    }

    #[test]
    fn slash_choices_include_store_backed_values() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![
            MessageRow {
                id: 1,
                thread_id: state.thread.id.clone(),
                turn: 1,
                role: "user".into(),
                provider: None,
                model: None,
                text: "question".into(),
                created_at: String::new(),
            },
            MessageRow {
                id: 2,
                thread_id: state.thread.id.clone(),
                turn: 1,
                role: "assistant".into(),
                provider: None,
                model: None,
                text: "answer".into(),
                created_at: String::new(),
            },
        ];
        state.input = "/copy ".to_string();
        assert_eq!(
            suggestions_for(&state)
                .into_iter()
                .map(|suggestion| suggestion.insert)
                .collect::<Vec<_>>(),
            vec!["/copy 1".to_string()]
        );
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        }
    }

    fn modified_key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        let mut key = key(code);
        key.modifiers = modifiers;
        key
    }

    fn state_with_prior_turn(home: &std::path::Path, store: &Arc<Mutex<BatonStore>>) -> TuiState {
        let mut state = test_state(home, store, Vec::new());
        {
            let guard = store.lock().unwrap();
            guard
                .add_message(
                    &state.thread.id,
                    1,
                    "user",
                    Some("claude"),
                    Some("m"),
                    "older question",
                )
                .unwrap();
            guard
                .add_message(
                    &state.thread.id,
                    1,
                    "assistant",
                    Some("claude"),
                    Some("m"),
                    "older answer",
                )
                .unwrap();
        }
        state
    }

    fn seed_terminal_turn(
        store: &Arc<Mutex<BatonStore>>,
        thread_id: &str,
        turn: i64,
        prompt: &str,
        phase: TurnPhase,
        error: Option<&str>,
    ) {
        seed_terminal_turn_for(
            store,
            thread_id,
            turn,
            prompt,
            phase,
            error,
            ProviderId::Claude,
        );
    }

    fn seed_terminal_turn_for(
        store: &Arc<Mutex<BatonStore>>,
        thread_id: &str,
        turn: i64,
        prompt: &str,
        phase: TurnPhase,
        error: Option<&str>,
        provider: ProviderId,
    ) {
        let guard = store.lock().unwrap();
        guard
            .add_message(
                thread_id,
                turn,
                "user",
                Some(provider.as_str()),
                None,
                prompt,
            )
            .unwrap();
        guard
            .start_turn_record(thread_id, turn, provider, None)
            .unwrap();
        guard
            .finish_turn_record(thread_id, turn, phase, error)
            .unwrap();
    }

    fn seed_session(store: &Arc<Mutex<BatonStore>>, thread_id: &str, provider: ProviderId) {
        store
            .lock()
            .unwrap()
            .upsert_provider_session(
                thread_id,
                provider,
                &format!("{provider}-session"),
                None,
                None,
            )
            .unwrap();
    }

    fn seed_running_task(
        store: &Arc<Mutex<BatonStore>>,
        run_id: &str,
        thread_id: &str,
        owner_pid: Option<u32>,
    ) {
        let guard = store.lock().unwrap();
        guard
            .create_orchestration_run_owned(
                run_id,
                "goal",
                ProviderId::Claude,
                "m",
                None,
                "{}",
                false,
                owner_pid,
                None,
            )
            .unwrap();
        guard
            .add_orchestration_task(
                &format!("{run_id}-task"),
                run_id,
                1,
                "title",
                ProviderId::Claude,
                "m",
                "prompt",
                None,
                None,
                None,
                Some(thread_id),
                "queued",
                None,
                None,
                "now",
                None,
                None,
                None,
                None,
            )
            .unwrap();
    }

    #[test]
    fn retry_picker_lists_retryable_turns_and_submits_the_selected_prompt() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn(
            &store,
            &thread_id,
            1,
            "first prompt",
            TurnPhase::Failed,
            Some("provider died"),
        );
        seed_terminal_turn(
            &store,
            &thread_id,
            2,
            "completed prompt",
            TurnPhase::Completed,
            None,
        );
        seed_terminal_turn(
            &store,
            &thread_id,
            3,
            "unverified prompt",
            TurnPhase::Unverified,
            Some("baton exited before the turn settled"),
        );
        seed_session(&store, &thread_id, ProviderId::Claude);
        state.permission_mode = PermissionMode::AcceptEdits;
        state.thread.session_mode = SessionMode::Orchestrate;
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/retry");

        let Overlay::RetryPicker { selected, choices } = &state.overlay else {
            panic!("expected the retry picker");
        };
        assert_eq!(*selected, 0);
        assert_eq!(
            choices.iter().map(|choice| choice.turn).collect::<Vec<_>>(),
            vec![3, 1]
        );
        assert!(choices
            .iter()
            .all(|choice| choice.prompt_preview != "completed prompt"));
        let screen = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(screen.contains("retry one turn"), "{screen}");
        assert!(screen.contains("unverified prompt"), "{screen}");
        assert!(screen.contains("session through turn 0"), "{screen}");
        assert!(screen.contains("current mode acceptEdits"), "{screen}");
        assert!(screen.contains("retry one turn"), "{screen}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        match engine_command_receiver.try_recv().expect("retry submit") {
            EngineCommand::Submit {
                thread_id: submitted_thread,
                text,
                permission_mode,
                skip_handoff,
                expected_provider,
                retry,
            } => {
                assert_eq!(submitted_thread, thread_id);
                assert_eq!(text, "unverified prompt");
                assert_eq!(permission_mode, PermissionMode::AcceptEdits);
                assert!(skip_handoff, "a retry on the same harness skips handoff");
                assert_eq!(expected_provider, Some(ProviderId::Claude));
                assert!(retry);
            }
            _ => panic!("expected a submit"),
        }
        let original = store
            .lock()
            .unwrap()
            .get_turn_record(&thread_id, 3)
            .unwrap()
            .expect("failed row remains");
        assert_eq!(original.phase, TurnPhase::Unverified);
        assert_eq!(
            original.error.as_deref(),
            Some("baton exited before the turn settled")
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("as one turn"));
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("resuming the native session through turn 0"));
    }

    #[test]
    fn retry_completion_and_direct_turn_use_the_same_eligible_rows() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn(
            &store,
            &thread_id,
            1,
            "failed prompt",
            TurnPhase::Failed,
            Some("provider died"),
        );
        seed_terminal_turn(
            &store,
            &thread_id,
            2,
            "completed prompt",
            TurnPhase::Completed,
            None,
        );
        seed_session(&store, &thread_id, ProviderId::Claude);
        store
            .lock()
            .unwrap()
            .start_turn_record(&thread_id, 4, ProviderId::Claude, None)
            .unwrap();
        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread_id, 4, TurnPhase::Failed, Some("no prompt"))
            .unwrap();
        state.goal = Some("current goal".into());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        state.input = "/retry ".to_string();
        assert_eq!(
            suggestions_for(&state)
                .into_iter()
                .map(|suggestion| suggestion.insert)
                .collect::<Vec<_>>(),
            vec!["/retry 1".to_string()]
        );

        handle_command(&mut state, &store, &engine_command_sender, "/retry 1");
        assert!(engine_command_receiver.try_recv().is_err());
        let Overlay::RetryPicker { selected, .. } = &state.overlay else {
            panic!("direct retry must open the preview picker");
        };
        assert_eq!(*selected, 0);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        match engine_command_receiver.try_recv().expect("retry submit") {
            EngineCommand::Submit {
                thread_id: submitted_thread,
                text,
                permission_mode,
                skip_handoff,
                expected_provider,
                retry,
            } => {
                assert_eq!(submitted_thread, thread_id);
                assert_eq!(text, "failed prompt");
                assert_eq!(permission_mode, PermissionMode::Default);
                assert!(skip_handoff);
                assert_eq!(expected_provider, Some(ProviderId::Claude));
                assert!(retry);
            }
            _ => panic!("expected a submit"),
        }

        handle_command(&mut state, &store, &engine_command_sender, "/retry 2");
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("turn 2 is completed"));

        handle_command(&mut state, &store, &engine_command_sender, "/retry 99");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("turn 99 does not exist"));

        handle_command(&mut state, &store, &engine_command_sender, "/retry 4");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("turn 4 has no stored user prompt"));

        handle_command(&mut state, &store, &engine_command_sender, "/retry 1 extra");
        assert_eq!(state.notice.as_deref(), Some("usage: /retry <turn>"));
    }

    #[test]
    fn retry_composer_prefers_an_exact_turn_over_a_longer_completion() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        for turn in [1, 10] {
            seed_terminal_turn(
                &store,
                &thread_id,
                turn,
                &format!("failed prompt {turn}"),
                TurnPhase::Failed,
                Some("provider died"),
            );
        }
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        for input in ["/retry 1", "/retry 10", "/retry 1 "] {
            state.overlay = Overlay::None;
            state.input = input.to_string();
            assert_eq!(
                suggestions_for(&state)
                    .first()
                    .map(|suggestion| suggestion.insert.as_str()),
                Some(input.trim_end()),
                "{input} must keep its exact choice first"
            );
            handle_composer_key(
                &mut state,
                &store,
                &engine_command_sender,
                key(KeyCode::Enter),
            );
            assert_eq!(state.input, "", "{input}");
            assert!(engine_command_receiver.try_recv().is_err(), "{input}");
            let Overlay::RetryPicker { selected, choices } = &state.overlay else {
                panic!("{input} must open the retry picker");
            };
            assert_eq!(
                choices[*selected].turn,
                input
                    .trim_end()
                    .trim_start_matches("/retry ")
                    .parse::<i64>()
                    .unwrap(),
                "{input}"
            );
        }

        state.overlay = Overlay::None;
        state.input = "/retry ".to_string();
        state.suggestion_index = 0;
        handle_composer_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(state.input, "/retry 10 ");
        handle_composer_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let Overlay::RetryPicker { selected, choices } = &state.overlay else {
            panic!("the selected completion must open the retry picker");
        };
        assert_eq!(choices[*selected].turn, 10);

        let only_ten_home = tempfile::tempdir().unwrap();
        let only_ten_store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut only_ten = test_state(only_ten_home.path(), &only_ten_store, Vec::new());
        seed_terminal_turn(
            &only_ten_store,
            &only_ten.thread.id.clone(),
            10,
            "failed prompt 10",
            TurnPhase::Failed,
            Some("provider died"),
        );
        let (only_ten_sender, mut only_ten_receiver) = tokio::sync::mpsc::unbounded_channel();
        only_ten.input = "/retry 1".to_string();
        handle_composer_key(
            &mut only_ten,
            &only_ten_store,
            &only_ten_sender,
            key(KeyCode::Enter),
        );
        assert!(only_ten_receiver.try_recv().is_err());
        assert!(matches!(only_ten.overlay, Overlay::None));
        assert!(only_ten
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("turn 1 does not exist"));
    }

    #[test]
    fn retry_picker_revalidates_the_selected_turn_before_submitting() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn(
            &store,
            &thread_id,
            1,
            "failed prompt",
            TurnPhase::Failed,
            Some("provider died"),
        );
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        assert!(matches!(state.overlay, Overlay::RetryPicker { .. }));
        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread_id, 1, TurnPhase::Completed, None)
            .unwrap();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("turn 1 is completed"));

        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread_id, 1, TurnPhase::Failed, Some("first error"))
            .unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        assert!(matches!(state.overlay, Overlay::RetryPicker { .. }));
        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread_id, 1, TurnPhase::Failed, Some("changed error"))
            .unwrap();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("changed while the picker was open"));

        seed_session(&store, &thread_id, ProviderId::Claude);
        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        store
            .lock()
            .unwrap()
            .upsert_provider_session(
                &thread_id,
                ProviderId::Claude,
                "changed-session",
                None,
                None,
            )
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("changed while the picker was open"));

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        store
            .lock()
            .unwrap()
            .set_thread_model(&thread_id, "changed-model")
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("changed while the picker was open"));

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        state.permission_mode = PermissionMode::BypassPermissions;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("changed while the picker was open"));

        store
            .lock()
            .unwrap()
            .mark_provider_session_covered(&thread_id, ProviderId::Claude, 5)
            .unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("already covers turn 5"));

        store
            .lock()
            .unwrap()
            .set_thread_provider(&thread_id, ProviderId::Claude, None)
            .unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        store
            .lock()
            .unwrap()
            .set_thread_provider(&thread_id, ProviderId::Codex, None)
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("changed while the picker was open"));

        store
            .lock()
            .unwrap()
            .set_thread_provider(&thread_id, ProviderId::Claude, None)
            .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"claude":"model-a"}}"#,
        )
        .unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"claude":"model-b"}}"#,
        )
        .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("changed while the picker was open"));
    }

    #[test]
    fn retry_refuses_to_overlap_running_queued_or_open_work() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn(
            &store,
            &thread_id,
            1,
            "failed prompt",
            TurnPhase::Failed,
            Some("provider died"),
        );
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for (setup, expected) in [
            (
                "running",
                "wait for the current work to finish before retrying",
            ),
            (
                "orchestration",
                "wait for the current orchestration to finish before retrying",
            ),
            (
                "rewind",
                "wait for the native rewind to finish before retrying",
            ),
            (
                "queue",
                "send or clear the 1 queued message(s) before retrying",
            ),
            (
                "open",
                "this thread still has an open turn; wait for settlement before retrying",
            ),
        ] {
            state.running = false;
            state.orchestration_pending = false;
            state.native_rewind_running = false;
            state.queued_messages.clear();
            if setup == "running" {
                state.running = true;
            } else if setup == "orchestration" {
                state.orchestration_pending = true;
            } else if setup == "rewind" {
                state.native_rewind_running = true;
            } else if setup == "queue" {
                state.queued_messages.push("queued".into());
            } else {
                store
                    .lock()
                    .unwrap()
                    .add_message(&thread_id, 2, "user", Some("claude"), None, "open")
                    .unwrap();
                store
                    .lock()
                    .unwrap()
                    .start_turn_record(&thread_id, 2, ProviderId::Claude, None)
                    .unwrap();
            }
            handle_command(&mut state, &store, &engine_command_sender, "/retry 1");
            assert!(engine_command_receiver.try_recv().is_err(), "{setup}");
            assert_eq!(state.notice.as_deref(), Some(expected), "{setup}");
        }
    }

    #[test]
    fn retry_rechecks_guards_after_the_picker_opens() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn(
            &store,
            &thread_id,
            1,
            "failed prompt",
            TurnPhase::Failed,
            Some("provider died"),
        );
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        state.running = true;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("wait for the current work to finish before retrying")
        );
        state.running = false;
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        state.orchestration_pending = true;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("wait for the current orchestration to finish before retrying")
        );
        state.orchestration_pending = false;
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        state.native_rewind_running = true;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("wait for the native rewind to finish before retrying")
        );
        state.native_rewind_running = false;
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        state.queued_messages.push("queued".into());
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("send or clear the 1 queued message(s) before retrying")
        );
        state.queued_messages.clear();
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        store
            .lock()
            .unwrap()
            .enqueue_message(&thread_id, "durable queue")
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("this thread still has queued messages; send or clear them before retrying")
        );
        store
            .lock()
            .unwrap()
            .clear_queued_messages(&thread_id)
            .unwrap();
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        store
            .lock()
            .unwrap()
            .add_message(&thread_id, 2, "user", Some("claude"), None, "open")
            .unwrap();
        store
            .lock()
            .unwrap()
            .start_turn_record(&thread_id, 2, ProviderId::Claude, None)
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("this thread still has an open turn; wait for settlement before retrying")
        );
        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread_id, 2, TurnPhase::Completed, None)
            .unwrap();
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        store
            .lock()
            .unwrap()
            .set_native_rewind_pending(&thread_id, ProviderId::Claude, 2)
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("a provider-native rewind is still pending; finish that rewind before retrying")
        );
        store
            .lock()
            .unwrap()
            .clear_native_rewind_pending(&thread_id)
            .unwrap();
        state.overlay = Overlay::None;

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        seed_running_task(&store, "ownerless-after-picker", &thread_id, None);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert_eq!(
            state.notice.as_deref(),
            Some("this thread is part of a running orchestration; inspect /runs and wait for it to finish before retrying")
        );
    }

    #[test]
    fn retry_reconciles_a_dead_owner_and_keeps_an_ownerless_run_blocked() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn(
            &store,
            &thread_id,
            1,
            "failed prompt",
            TurnPhase::Failed,
            Some("provider died"),
        );
        seed_running_task(&store, "dead-owner", &thread_id, Some(0));
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/retry 1");
        assert!(matches!(state.overlay, Overlay::RetryPicker { .. }));
        assert!(engine_command_receiver.try_recv().is_err());
        {
            let guard = store.lock().unwrap();
            let run = guard
                .find_orchestration_runs("dead-owner")
                .unwrap()
                .into_iter()
                .next()
                .unwrap();
            let task = guard.list_orchestration_tasks("dead-owner").unwrap();
            assert_ne!(run.status, "running");
            assert_eq!(task[0].status, "failed");
        }

        state.overlay = Overlay::None;
        seed_running_task(&store, "ownerless", &thread_id, None);
        handle_command(&mut state, &store, &engine_command_sender, "/retry 1");
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(
            state.notice.as_deref(),
            Some("this thread is part of a running orchestration; inspect /runs and wait for it to finish before retrying")
        );
    }

    #[test]
    fn retry_refuses_a_turn_from_another_harness() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        seed_terminal_turn_for(
            &store,
            &thread_id,
            1,
            "codex prompt",
            TurnPhase::Failed,
            Some("provider died"),
            ProviderId::Codex,
        );
        store
            .lock()
            .unwrap()
            .set_thread_model(&thread_id, "claude-test-model")
            .unwrap();
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        let Overlay::RetryPicker { choices, .. } = &state.overlay else {
            panic!("expected the retry picker");
        };
        assert_eq!(choices.len(), 1);
        assert!(!choices[0].same_provider);
        let screen = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(screen.contains("current mode default"), "{screen}");
        assert!(screen.contains("claude/claude-test-model"), "{screen}");
        assert!(screen.contains("switch to codex to retry"), "{screen}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(engine_command_receiver.try_recv().is_err());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("switch back to codex before retrying"));
    }

    #[test]
    fn retry_completion_lists_every_eligible_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        for turn in 1..=10 {
            let prompt = if turn == 10 {
                "x".repeat(500)
            } else {
                format!("prompt {turn}")
            };
            seed_terminal_turn(
                &store,
                &thread_id,
                turn,
                &prompt,
                TurnPhase::Failed,
                Some("provider died"),
            );
        }
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultModels":{"claude":"configured-model"}}"#,
        )
        .unwrap();

        state.input = "/retry ".to_string();
        let choices = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert_eq!(choices.len(), 10, "{choices:?}");
        assert!(choices.contains(&"/retry 1".to_string()));
        assert!(choices.contains(&"/retry 10".to_string()));

        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/retry");
        let Overlay::RetryPicker {
            selected, choices, ..
        } = &state.overlay
        else {
            panic!("expected the retry picker");
        };
        assert_eq!(*selected, 0);
        assert_eq!(choices.len(), 10);
        assert_eq!(choices[0].prompt_len, 500);
        assert_eq!(choices[0].prompt_preview.chars().count(), 240);
        let screen = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(screen.contains("no session; prompt only"), "{screen}");
        assert!(screen.contains("turn 10 failed"), "{screen}");
        assert!(screen.contains("claude/configured-model"), "{screen}");
    }

    #[test]
    fn retry_picker_window_follows_the_selected_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::RetryPicker {
            selected: 9,
            choices: (1..=10)
                .rev()
                .map(|turn| RetryChoice {
                    turn,
                    phase: TurnPhase::Failed,
                    provider: ProviderId::Claude.into(),
                    model: None,
                    error_preview: Some("provider died".into()),
                    message_id: turn,
                    prompt_preview: format!("prompt {turn}"),
                    prompt_len: format!("prompt {turn}").chars().count(),
                    same_provider: true,
                    current_provider: ProviderId::Claude.into(),
                    current_provider_id: ProviderId::Claude,
                    current_model: None,
                    effective_model: "claude-test-model".into(),
                    permission_mode: PermissionMode::Default,
                    native_session_id: None,
                    session_covered_turn: None,
                })
                .collect(),
        };

        let screen = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(screen.contains("turn 1 failed"), "selected row: {screen}");
        assert!(!screen.contains("turn 10 "), "oldest row hidden: {screen}");
        assert!(screen.contains("10/10"), "position: {screen}");
    }

    #[test]
    fn retry_completion_refreshes_when_a_running_turn_fails() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        store
            .lock()
            .unwrap()
            .add_message(
                &thread_id,
                1,
                "user",
                Some("claude"),
                None,
                "running prompt",
            )
            .unwrap();
        store
            .lock()
            .unwrap()
            .start_turn_record(&thread_id, 1, ProviderId::Claude, None)
            .unwrap();
        state.history = store.lock().unwrap().list_messages(&thread_id).unwrap();
        state.input = "/retry ".to_string();
        assert!(suggestions_for(&state).is_empty());

        store
            .lock()
            .unwrap()
            .finish_turn_record(&thread_id, 1, TurnPhase::Failed, Some("provider died"))
            .unwrap();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id,
                ok: false,
                error: Some("provider died".into()),
                phase: TurnPhase::Failed,
            },
            &engine_command_sender,
        );

        let choices = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert_eq!(choices, vec!["/retry 1".to_string()]);
    }

    #[test]
    fn retry_picker_sanitizes_prompt_and_error_previews() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::RetryPicker {
            selected: 0,
            choices: vec![RetryChoice {
                turn: 1,
                phase: TurnPhase::Failed,
                provider: ProviderId::Claude.into(),
                model: None,
                error_preview: Some("bell\u{7} error".into()),
                message_id: 1,
                prompt_preview: "bad\t\u{1b}[31m prompt".into(),
                prompt_len: 16,
                same_provider: true,
                current_provider: ProviderId::Claude.into(),
                current_provider_id: ProviderId::Claude,
                current_model: None,
                effective_model: "claude-test-model".into(),
                permission_mode: PermissionMode::Default,
                native_session_id: None,
                session_covered_turn: None,
            }],
        };

        let screen = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(!screen.contains('\u{1b}'), "raw escape: {screen}");
        assert!(!screen.contains('\u{7}'), "raw bell: {screen}");
        assert!(!screen.contains('\t'), "raw tab: {screen}");
        assert!(
            screen.contains("bad �[31m prompt"),
            "sanitized prompt: {screen}"
        );
        assert!(screen.contains("bell� error"), "sanitized error: {screen}");

        state.overlay = Overlay::RetryPicker {
            selected: 0,
            choices: vec![RetryChoice {
                turn: 1,
                phase: TurnPhase::Failed,
                provider: ProviderId::Claude.into(),
                model: None,
                error_preview: Some(format!("first\n{}", "e".repeat(159))),
                message_id: 1,
                prompt_preview: "p".repeat(240),
                prompt_len: 1000,
                same_provider: true,
                current_provider: ProviderId::Claude.into(),
                current_provider_id: ProviderId::Claude,
                current_model: None,
                effective_model: "claude-test-model".into(),
                permission_mode: PermissionMode::Default,
                native_session_id: None,
                session_covered_turn: None,
            }],
        };
        let narrow = buffer_lines(&render_state(&state, 60, 20)).join("\n");
        assert!(narrow.contains("selected prompt (1000 chars)"), "{narrow}");
        assert!(narrow.contains("error: first e"), "{narrow}");
        assert_eq!(narrow.matches("error:").count(), 1, "{narrow}");
        let narrow = buffer_lines(&render_state(&state, 80, 24)).join("\n");
        assert!(narrow.contains("retry one turn"), "{narrow}");
        assert!(narrow.contains("current mode default"), "{narrow}");
        assert!(narrow.contains("claude/claude-test-model"), "{narrow}");
        assert!(narrow.contains("no session; prompt only"), "{narrow}");
    }

    #[test]
    fn a_handoff_opens_a_preview_instead_of_sending() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = state_with_prior_turn(home.path(), &store);
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        submit(&mut state, &store, &engine_command_sender, "next".into());

        let Overlay::HandoffPreview { pending } = &state.overlay else {
            panic!("expected a handoff preview");
        };
        assert_eq!(pending.unseen, 2, "both prior messages are unseen");
        assert!(
            pending.payload.contains("older question"),
            "{}",
            pending.payload
        );
        assert!(pending.payload.contains("next"), "{}", pending.payload);
        assert!(
            engine_command_receiver.try_recv().is_err(),
            "nothing sends before confirmation"
        );
    }

    #[test]
    fn the_preview_sends_with_a_handoff_or_without_one() {
        for (choice, expected_skip) in [(KeyCode::Enter, false), (KeyCode::Char('n'), true)] {
            let home = tempfile::tempdir().unwrap();
            let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
            let mut state = state_with_prior_turn(home.path(), &store);
            let (engine_command_sender, mut engine_command_receiver) =
                tokio::sync::mpsc::unbounded_channel();
            submit(&mut state, &store, &engine_command_sender, "next".into());
            handle_key(&mut state, &store, &engine_command_sender, key(choice));
            assert!(matches!(state.overlay, Overlay::None));
            match engine_command_receiver
                .try_recv()
                .expect("a submit is dispatched")
            {
                EngineCommand::Submit {
                    text, skip_handoff, ..
                } => {
                    assert_eq!(text, "next");
                    assert_eq!(skip_handoff, expected_skip, "{choice:?}");
                }
                _ => panic!("expected a submit"),
            }
        }
    }

    #[test]
    fn escaping_the_preview_returns_the_prompt_to_the_composer() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = state_with_prior_turn(home.path(), &store);
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        submit(&mut state, &store, &engine_command_sender, "next".into());
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.input, "next");
        assert!(
            engine_command_receiver.try_recv().is_err(),
            "cancelling sends nothing"
        );
    }

    #[test]
    fn a_first_turn_or_a_caught_up_provider_sends_without_a_preview() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        submit(&mut state, &store, &engine_command_sender, "first".into());
        assert!(
            matches!(state.overlay, Overlay::None),
            "nothing to hand off"
        );

        let mut state = state_with_prior_turn(home.path(), &store);
        {
            let guard = store.lock().unwrap();
            guard
                .upsert_provider_session(
                    &state.thread.id,
                    state.thread.current_provider,
                    "s1",
                    None,
                    None,
                )
                .unwrap();
            guard
                .mark_provider_session_covered(&state.thread.id, state.thread.current_provider, 1)
                .unwrap();
        }
        submit(&mut state, &store, &engine_command_sender, "next".into());
        assert!(
            matches!(state.overlay, Overlay::None),
            "a caught-up provider needs no handoff"
        );
    }

    #[test]
    fn bell_flag_reaches_the_tui_state_from_config() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        assert!(
            !state.bell_enabled,
            "the bell is off unless config turns it on"
        );

        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"notifications":{"bell":true}}"#,
        )
        .unwrap();
        state = test_state(home.path(), &store, Vec::new());
        assert!(state.bell_enabled);
    }

    #[test]
    fn settings_picker_shows_global_and_read_only_harness_options() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"defaultMode":"single","notifications":{"bell":true}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/settings");

        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("claude + global"), "{text}");
        assert!(text.contains("default session mode: single"), "{text}");
        assert!(text.contains("notifications bell: on"), "{text}");
        assert!(text.contains("options: orchestrate · [single]"), "{text}");
        assert!(text.contains("permission mode · read-only"), "{text}");
        assert!(
            text.contains("api key · read-only"),
            "{text}"
        );
    }

    #[test]
    fn settings_picker_writes_global_values_and_preserves_other_config() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"defaultModels":{"claude":"custom-model"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/settings");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Right),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        assert_eq!(
            crate::config::get_default_session_mode(home.path()),
            SessionMode::Single
        );
        assert_eq!(state.thread.session_mode, SessionMode::Orchestrate);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("applies to new sessions"));

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Tab),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        assert!(state.bell_enabled);
        assert!(crate::config::notifications(home.path()).bell);
        assert_eq!(state.notice.as_deref(), Some("notifications bell on"));
        let config: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(crate::config::config_path(home.path())).unwrap(),
        )
        .unwrap();
        assert_eq!(config["defaultModels"]["claude"], "custom-model");
        assert_eq!(config["defaultMode"], "single");

        handle_command(&mut state, &store, &engine_command_sender, "/new");
        assert_eq!(state.thread.session_mode, SessionMode::Single);
    }

    #[test]
    fn settings_picker_keeps_provider_rows_read_only() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/settings");

        for _ in 0..2 {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                key(KeyCode::Down),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Right),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        assert!(matches!(state.overlay, Overlay::SettingsPicker { .. }));
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("claude permission mode option: acceptEdits · read-only"));
        assert!(!crate::config::config_path(home.path()).exists());
    }

    #[test]
    fn settings_picker_refuses_to_overwrite_malformed_config() {
        let home = tempfile::tempdir().unwrap();
        let malformed = r#"{"providers":{"claude":{"api_key":"keep-me"},"#;
        std::fs::write(crate::config::config_path(home.path()), malformed).unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/settings");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );

        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("cannot save config"));
        assert_eq!(
            std::fs::read_to_string(crate::config::config_path(home.path())).unwrap(),
            malformed
        );
    }

    #[test]
    fn transcript_render_never_emits_child_control_sequences() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![MessageRow {
            id: 1,
            thread_id: state.thread.id.clone(),
            turn: 1,
            role: "assistant".into(),
            provider: Some("claude".into()),
            model: None,
            text: "before\u{1b}]0;spoofed title\u{7}\u{1b}[2Jafter".into(),
            created_at: String::new(),
        }];
        let rendered: String = buffer_lines(&render_state(&state, 80, 24)).join("\n");
        assert!(
            !rendered.contains('\u{1b}'),
            "escape introducer reached the terminal buffer"
        );
        assert!(
            !rendered.contains('\u{7}'),
            "bell reached the terminal buffer"
        );
        assert!(
            rendered.contains('\u{fffd}'),
            "the sanitizer must replace the escape introducer, not rely on the renderer to drop it"
        );
        assert!(rendered.contains("spoofed title"));
        assert!(rendered.contains("after"));
    }

    #[test]
    fn free_form_commands_show_their_usage() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "/find ".to_string();
        assert_eq!(
            composer_hint(&state).as_deref(),
            Some("/find <text> · enter runs it"),
            "a free-form command has no choice to complete"
        );
        state.input = "/mcp add ".to_string();
        assert_eq!(
            composer_hint(&state).as_deref(),
            Some("/mcp add <name> <command> [args...] · enter runs it")
        );
    }

    #[test]
    fn tab_completes_slash_argument_and_enter_runs_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.input = "/mode ".to_string();
        handle_composer_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Tab, KeyModifiers::empty()),
        );
        assert_eq!(state.input, "/mode default ");
        handle_composer_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        assert_eq!(state.permission_mode, PermissionMode::Default);
        assert_eq!(state.input, "");
    }

    #[test]
    fn suggestion_window_follows_selection() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "/".to_string();
        state.suggestion_index = 10;

        let suggestions = suggestions_for(&state);
        let count = suggestions.len();
        assert!(count >= 33, "the built-in command list is available");

        let buffer = render_state(&state, 100, 30);
        let text = buffer_lines(&buffer).join("\n");

        assert!(
            text.contains(&format!("11/{count}")),
            "position indicator must reflect the selection"
        );
        let selected = suggestions[10].insert.clone();
        assert!(
            text.contains(&selected),
            "selected command {selected} must be visible"
        );
        assert!(
            !text.contains("/switch"),
            "commands above the window must be hidden"
        );
        assert!(
            !text.contains("/clear"),
            "commands below the window must be hidden"
        );

        let row = buffer_lines(&buffer)
            .iter()
            .position(|line| line.contains(&selected))
            .expect("selected row rendered");
        let styled = (0..buffer.area.width).any(|x| {
            let cell = buffer.get(x, row as u16);
            cell.fg == COLORS.accent && cell.modifier.contains(Modifier::BOLD)
        });
        assert!(styled, "selected row must be highlighted");
    }

    #[test]
    fn approvals_stack_over_pickers_without_losing_them() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::SwitchPicker { selected: 2 };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let (first_sender, mut first_receiver) = tokio::sync::oneshot::channel();
        let (second_sender, mut second_receiver) = tokio::sync::oneshot::channel();
        let thread_id = state.thread.id.clone();
        apply_turn_event_for_thread(
            &mut state,
            thread_id.clone(),
            TurnEvent::ApprovalRequest {
                id: "first".into(),
                kind: "permissions".into(),
                summary: "run first".into(),
                respond: first_sender,
            },
        );
        apply_turn_event_for_thread(
            &mut state,
            thread_id,
            TurnEvent::ApprovalRequest {
                id: "second".into(),
                kind: "permissions".into(),
                summary: "run second".into(),
                respond: second_sender,
            },
        );
        assert_eq!(state.approvals.len(), 2);

        let key = |code| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('n')),
        );
        assert_eq!(second_receiver.try_recv().unwrap(), ApprovalDecision::Deny);
        assert_eq!(state.approvals.len(), 1, "the older approval stays queued");
        assert!(
            matches!(state.overlay, Overlay::SwitchPicker { selected: 2 }),
            "answering a request must not destroy the picker underneath"
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('y')),
        );
        assert_eq!(first_receiver.try_recv().unwrap(), ApprovalDecision::Accept);
        assert!(state.approvals.is_empty());
        assert!(matches!(
            state.overlay,
            Overlay::SwitchPicker { selected: 2 }
        ));
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("accepted once"));
    }

    #[test]
    fn child_approvals_are_cleared_by_the_child_turn_only() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let current_id = state.thread.id.clone();
        let child_id = "child-thread".to_string();
        let (current_sender, _current_receiver) = tokio::sync::oneshot::channel();
        let (child_sender, _child_receiver) = tokio::sync::oneshot::channel();
        apply_turn_event_for_thread(
            &mut state,
            current_id.clone(),
            TurnEvent::ApprovalRequest {
                id: "current".into(),
                kind: "permissions".into(),
                summary: "current request".into(),
                respond: current_sender,
            },
        );
        apply_turn_event_for_thread(
            &mut state,
            child_id.clone(),
            TurnEvent::ApprovalRequest {
                id: "child".into(),
                kind: "permissions".into(),
                summary: "child request".into(),
                respond: child_sender,
            },
        );
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id: child_id,
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &engine_command_sender,
        );
        assert_eq!(state.approvals.len(), 1);
        assert_eq!(state.approvals[0].thread_id, current_id);
        let current_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id: current_id,
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &engine_command_sender,
        );
        assert!(state.approvals.is_empty());
    }

    #[test]
    fn an_approval_can_be_answered_while_review_is_open() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![review_diff_message(&state.thread.id)];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        assert!(state.review.is_some());
        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        let thread_id = state.thread.id.clone();
        apply_turn_event_for_thread(
            &mut state,
            thread_id,
            TurnEvent::ApprovalRequest {
                id: "review-approval".into(),
                kind: "permissions".into(),
                summary: "edit file".into(),
                respond: sender,
            },
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Char('a'),
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert_eq!(receiver.try_recv().unwrap(), ApprovalDecision::AcceptAlways);
        assert!(state.approvals.is_empty());
        assert!(state.review.is_some(), "review resumes after the approval");
    }

    #[test]
    fn runs_without_an_argument_opens_a_picker_and_enter_opens_the_report() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        {
            let guard = store.lock().unwrap();
            guard
                .create_orchestration_run(
                    "run-aaaaaaaa",
                    "first goal",
                    ProviderId::Codex,
                    "m",
                    Some("first summary"),
                    "{}",
                    false,
                )
                .unwrap();
            guard
                .create_orchestration_run(
                    "run-bbbbbbbb",
                    "second goal",
                    ProviderId::Codex,
                    "m",
                    Some("second summary"),
                    "{}",
                    false,
                )
                .unwrap();
        }
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &sender, "/runs");
        let Overlay::RunPicker { runs, .. } = &state.overlay else {
            panic!("expected the run picker");
        };
        assert_eq!(runs.len(), 2, "both runs are offered");

        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state.orchestration_report.is_some(),
            "enter opens the report"
        );
    }

    #[test]
    fn copy_without_an_argument_opens_a_picker_of_replies() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        state.history = vec![
            MessageRow {
                id: 1,
                thread_id: thread_id.clone(),
                turn: 1,
                role: "assistant".into(),
                provider: None,
                model: None,
                text: "older reply".into(),
                created_at: String::new(),
            },
            MessageRow {
                id: 2,
                thread_id,
                turn: 2,
                role: "assistant".into(),
                provider: None,
                model: None,
                text: "newer reply".into(),
                created_at: String::new(),
            },
        ];
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &sender, "/copy");
        let Overlay::CopyPicker { replies, .. } = &state.overlay else {
            panic!("expected the copy picker");
        };
        assert_eq!(replies.len(), 2, "both replies are offered");
        assert_eq!(replies[0].position, 1);
        assert_eq!(replies[0].text, "newer reply", "newest first");

        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("copied assistant reply 1"));
    }

    #[test]
    fn model_on_a_new_thread_persists_it_before_asking_for_the_catalog() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread = store.lock().unwrap().draft_thread(NewThread {
            title: "draft".into(),
            cwd: home.path().to_string_lossy().to_string(),
            current_provider: ProviderId::Codex,
            current_model: None,
        });
        assert!(
            store
                .lock()
                .unwrap()
                .get_thread(&state.thread.id)
                .unwrap()
                .is_none(),
            "a new thread starts unpersisted, which is what the catalog request trips over"
        );
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &sender, "/model");
        assert!(
            store
                .lock()
                .unwrap()
                .get_thread(&state.thread.id)
                .unwrap()
                .is_some(),
            "the catalog request targets this thread, so it must exist"
        );
    }

    #[test]
    fn model_without_an_argument_opens_the_picker_for_the_current_harness() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.set_session_mode(&store, SessionMode::Orchestrate);
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &sender, "/model");
        let Overlay::ModelPicker {
            provider,
            models,
            switch_mode,
            ..
        } = &state.overlay
        else {
            panic!("expected the model picker, got a different overlay");
        };
        assert_eq!(*provider, state.thread.current_provider);
        assert!(!switch_mode, "/model must not change the session mode");
        assert!(
            models.len() > 1,
            "the picker lists every catalog model, not just the current one: {models:?}"
        );

        let chosen = models[models.len() - 1].clone();
        state.overlay = Overlay::ModelPicker {
            provider: *provider,
            models: models.clone(),
            selected: models.len() - 1,
            filter: String::new(),
            switch_mode: false,
        };
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert_eq!(state.thread.current_model.as_deref(), Some(chosen.as_str()));
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(
            state.thread.session_mode,
            SessionMode::Orchestrate,
            "choosing a model keeps orchestrate mode"
        );
    }

    #[test]
    fn model_picker_window_follows_a_large_live_catalog() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::ModelPicker {
            provider: ProviderId::Codex,
            models: (0..20).map(|index| format!("model-{index:02}")).collect(),
            selected: 15,
            filter: String::new(),
            switch_mode: true,
        };
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("16/20"), "position header: {text}");
        assert!(text.contains("model-15"), "selected model: {text}");
        assert!(
            !text.contains("model-00"),
            "first row should be outside the window"
        );
    }

    #[test]
    fn model_picker_can_filter_a_live_catalog() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::ModelPicker {
            provider: ProviderId::Codex,
            models: vec![
                "alpha-model".into(),
                "beta-model".into(),
                "gamma-model".into(),
            ],
            selected: 0,
            filter: String::new(),
            switch_mode: true,
        };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('b')),
        );
        let text = buffer_lines(&render_state(&state, 80, 30)).join("\n");
        assert!(text.contains("beta-model"), "filtered row: {text}");
        assert!(!text.contains("alpha-model"), "non-match hidden: {text}");
        assert!(text.contains("filter \"b\""), "filter visible: {text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.thread.current_provider, ProviderId::Codex);
        assert_eq!(state.thread.current_model.as_deref(), Some("beta-model"));
    }

    #[test]
    fn live_model_catalog_updates_the_open_picker_without_losing_selection() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::ModelPicker {
            provider: ProviderId::Codex,
            models: vec!["selected-model".into()],
            selected: 0,
            filter: String::new(),
            switch_mode: true,
        };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let thread_id = state.thread.id.clone();
        let request_id = state.model_request_id;
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::ModelsLoaded {
                thread_id,
                provider: ProviderId::Codex,
                request_id,
                models: vec!["selected-model".into(), "live-model".into()],
                live: 2,
                cached: 0,
                error: None,
            },
            &engine_command_sender,
        );
        match &state.overlay {
            Overlay::ModelPicker {
                models, selected, ..
            } => {
                assert!(models.iter().any(|model| model == "live-model"));
                assert_eq!(
                    models.get(*selected).map(String::as_str),
                    Some("selected-model")
                );
            }
            _ => panic!("model picker closed"),
        }
        assert!(
            state.notice.as_deref().unwrap_or("").contains("live model"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn stale_model_catalog_response_is_ignored() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::ModelPicker {
            provider: ProviderId::Codex,
            models: vec!["current-model".into()],
            selected: 0,
            filter: String::new(),
            switch_mode: true,
        };
        state.model_request_id = 2;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let thread_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::ModelsLoaded {
                thread_id: thread_id.clone(),
                provider: ProviderId::Codex,
                request_id: 1,
                models: vec!["stale-model".into()],
                live: 1,
                cached: 0,
                error: None,
            },
            &engine_command_sender,
        );
        match &state.overlay {
            Overlay::ModelPicker { models, .. } => {
                assert_eq!(models, &vec!["current-model".to_string()]);
            }
            _ => panic!("model picker closed"),
        }
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::ModelsLoaded {
                thread_id,
                provider: ProviderId::Codex,
                request_id: 2,
                models: vec!["fresh-model".into()],
                live: 1,
                cached: 0,
                error: None,
            },
            &engine_command_sender,
        );
        match &state.overlay {
            Overlay::ModelPicker { models, .. } => {
                assert!(models.iter().any(|model| model == "fresh-model"));
                assert!(!models.iter().any(|model| model == "stale-model"));
            }
            _ => panic!("model picker closed"),
        }
    }

    #[test]
    fn transcript_scroll_shows_older_lines() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap()
            .id;
        let history: Vec<MessageRow> = (1..=30)
            .map(|index| history_message(&thread_id, index))
            .collect();
        let mut state = test_state(home.path(), &store, history);

        let bottom = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(
            bottom.contains("message 30"),
            "bottom view shows the newest message"
        );
        assert!(
            !bottom.contains("message 01"),
            "oldest message is off-screen"
        );

        state.scroll_offset = 8;
        let scrolled = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(
            scrolled.contains("8 lines above"),
            "scroll indicator must render"
        );
        assert!(
            !scrolled.contains("message 30"),
            "scrolled view must move away from the bottom"
        );
        assert!(
            scrolled.contains("message 15"),
            "scrolled view must show older content"
        );
    }

    #[test]
    fn transcript_mouse_selection_maps_visible_rows_and_copies() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap()
            .id;
        let history: Vec<MessageRow> = (1..=30)
            .map(|index| history_message(&thread_id, index))
            .collect();
        let mut state = test_state(home.path(), &store, history);
        let _ = render_state(&state, 100, 30);
        let (area, content_start, content_rows, second_line_len) = {
            let view = state.transcript_view.borrow();
            let view = view.as_ref().expect("transcript viewport recorded");
            assert!(
                view.total > view.content_rows,
                "history must overflow the viewport"
            );
            assert!(view.content_rows >= 2);
            let second_len = view
                .plain
                .get(view.content_start + 1)
                .map(|line| line.chars().count())
                .unwrap_or(0);
            (view.area, view.content_start, view.content_rows, second_len)
        };
        let mouse = |kind: crossterm::event::MouseEventKind, column: u16, row: u16| {
            crossterm::event::MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::empty(),
            }
        };
        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                area.x,
                area.y,
            ),
        );
        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
                area.x + area.width.saturating_sub(1),
                area.y + 1,
            ),
        );
        let (start, end) = state
            .transcript_selection
            .get()
            .expect("drag creates a character range");
        assert_eq!(
            start,
            TranscriptPoint {
                line: content_start,
                column: 0
            }
        );
        assert_eq!(
            end,
            TranscriptPoint {
                line: content_start + 1,
                column: (area.width.saturating_sub(1) as usize).min(second_line_len)
            }
        );

        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
                area.x + area.width.saturating_sub(1),
                area.y + area.height + 10,
            ),
        );
        let (_, end) = state
            .transcript_selection
            .get()
            .expect("dragging past the bottom keeps a range");
        assert_eq!(
            end.line,
            content_start + content_rows - 1,
            "dragging past the bottom clamps to the last visible line"
        );

        let buffer = render_state(&state, 100, 30);
        let highlighted = (0..100).any(|x| buffer.get(x, area.y).bg == COLORS.selection_bg);
        assert!(
            highlighted,
            "selected transcript row must carry the selection background"
        );
    }

    #[test]
    fn transcript_selection_copies_character_ranges() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let state = test_state(home.path(), &store, Vec::new());
        *state.transcript_view.borrow_mut() = Some(TranscriptViewport {
            area: Rect {
                x: 0,
                y: 0,
                width: 20,
                height: 2,
            },
            content_top: 0,
            content_start: 0,
            content_rows: 2,
            total: 2,
            plain: vec!["alpha beta".to_string(), "gamma delta".to_string()],
        });
        state.transcript_selection.set(Some((
            TranscriptPoint { line: 0, column: 2 },
            TranscriptPoint { line: 1, column: 5 },
        )));
        let (text, lines, chars) = transcript_selection_text(&state).expect("selected text");
        assert_eq!(text, "pha beta\ngamma");
        assert_eq!(lines, 2);
        assert_eq!(chars, 14);

        state.transcript_selection.set(Some((
            TranscriptPoint { line: 1, column: 5 },
            TranscriptPoint { line: 0, column: 2 },
        )));
        let (reversed, _, _) = transcript_selection_text(&state).expect("reversed selection");
        assert_eq!(reversed, text, "a reverse drag copies the same range");
    }

    #[test]
    fn transcript_selection_tints_only_the_selected_characters() {
        let mut line = Line::from(vec![Span::raw("abcdef")]);
        tint_line_range(&mut line, 2, 4, COLORS.selection_bg);
        assert_eq!(line_plain_text(&line), "abcdef");
        assert_eq!(line.spans.len(), 3);
        assert_eq!(line.spans[0].content.as_ref(), "ab");
        assert_eq!(line.spans[1].content.as_ref(), "cd");
        assert_eq!(line.spans[1].style.bg, Some(COLORS.selection_bg));
        assert_eq!(line.spans[2].content.as_ref(), "ef");
        assert_ne!(line.spans[2].style.bg, Some(COLORS.selection_bg));
    }

    #[test]
    fn transcript_scroll_indicator_is_not_selectable() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap()
            .id;
        let history: Vec<MessageRow> = (1..=30)
            .map(|index| history_message(&thread_id, index))
            .collect();
        let mut state = test_state(home.path(), &store, history);
        state.scroll_offset = 8;
        let _ = render_state(&state, 100, 30);
        let (area, content_start) = {
            let view = state.transcript_view.borrow();
            let view = view.as_ref().expect("transcript viewport recorded");
            (view.area, view.content_start)
        };
        assert!(transcript_line_at(&state, area.x, area.y).is_none());
        assert_eq!(
            transcript_line_at(&state, area.x, area.y + 1),
            Some(content_start)
        );
    }

    #[test]
    fn switch_updates_composer_immediately() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        assert_eq!(state.thread.current_provider, ProviderId::Claude);

        perform_switch(
            &mut state,
            &store,
            ProviderId::Codex,
            Some("sample/zai-org/glm-5-3".to_string()),
        );

        assert_eq!(
            state.thread.current_provider,
            ProviderId::Codex,
            "in-memory thread must reflect the switch"
        );
        assert_eq!(
            state.thread.current_model.as_deref(),
            Some("sample/zai-org/glm-5-3")
        );
        let persisted = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(persisted.current_provider, ProviderId::Codex);

        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        let composer_row = text
            .lines()
            .find(|line| line.contains("codex") || line.contains("claude"))
            .expect("composer provider row rendered");
        assert!(
            composer_row.contains("codex"),
            "composer must show the new provider: {composer_row}"
        );
        assert!(
            composer_row.contains("sample/zai-org/glm-5-3"),
            "composer must show the new model: {composer_row}"
        );
    }

    #[test]
    fn model_command_updates_composer_immediately() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/model claude-opus-5-5",
        );

        assert_eq!(
            state.thread.current_model.as_deref(),
            Some("claude-opus-5-5")
        );
        let persisted = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(persisted.current_model.as_deref(), Some("claude-opus-5-5"));
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(
            text.contains("claude-opus-5-5"),
            "composer must show the new model immediately"
        );
    }

    #[test]
    fn effort_command_persists_and_clears() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/effort High");
        assert_eq!(state.thread.reasoning_effort.as_deref(), Some("high"));
        let persisted = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(persisted.reasoning_effort.as_deref(), Some("high"));
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(
            text.contains("@high"),
            "banner must show the effort immediately: {text}"
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/effort default",
        );
        assert_eq!(state.thread.reasoning_effort, None);
        let persisted = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(persisted.reasoning_effort, None);
    }

    #[test]
    fn effort_command_rejects_a_level_it_does_not_offer() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Codex;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        for value in ["bogus", "x-high", "minimal"] {
            handle_command(
                &mut state,
                &store,
                &engine_command_sender,
                &format!("/effort {value}"),
            );
            assert_eq!(
                state.thread.reasoning_effort, None,
                "/effort {value} must not set an unoffered level"
            );
            assert!(
                matches!(state.overlay, Overlay::EffortPicker { .. }),
                "/effort {value} must open the picker"
            );
            let notice = state.notice.as_deref().unwrap_or("");
            assert!(notice.contains("unknown effort"), "{notice}");
            assert!(notice.contains("xhigh"), "{notice}");
            state.overlay = Overlay::None;
        }

        handle_command(&mut state, &store, &engine_command_sender, "/effort MAX");
        assert_eq!(state.thread.reasoning_effort.as_deref(), Some("max"));
    }

    #[test]
    fn input_selection_renders_orange_highlight() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "hello world".to_string();
        state.selection = Some((0, 5));

        let buffer = render_state(&state, 100, 30);
        let (origin_x, origin_y) = state.input_origin.get();
        assert!(origin_y > 0, "input origin must be recorded during draw");
        let selected_cells_orange = (origin_x..origin_x + 5)
            .filter(|&x| buffer.get(x, origin_y).bg == COLORS.accent)
            .count();
        assert_eq!(
            selected_cells_orange, 5,
            "selected 'hello' must carry the orange background"
        );
        assert_ne!(
            buffer.get(origin_x + 6, origin_y).bg,
            COLORS.accent,
            "unselected text must not be highlighted"
        );

        state.selection = Some((6, 11));
        let buffer = render_state(&state, 100, 30);
        let world_orange = (origin_x + 6..origin_x + 11)
            .filter(|&x| buffer.get(x, origin_y).bg == COLORS.accent)
            .count();
        assert_eq!(world_orange, 5, "a later range highlights only that range");
    }

    #[test]
    fn mouse_drag_builds_selection_from_input_origin() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "hello world".to_string();
        render_state(&state, 100, 30);
        let (origin_x, origin_y) = state.input_origin.get();

        let mouse =
            |kind: crossterm::event::MouseEventKind, column: u16| crossterm::event::MouseEvent {
                kind,
                column,
                row: origin_y,
                modifiers: KeyModifiers::empty(),
            };
        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                origin_x,
            ),
        );
        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
                origin_x + 5,
            ),
        );
        assert_eq!(
            state.selection,
            Some((0, 5)),
            "drag from the first column selects 'hello'"
        );

        let buffer = render_state(&state, 100, 30);
        let orange = (origin_x..origin_x + 5)
            .filter(|&x| buffer.get(x, origin_y).bg == COLORS.accent)
            .count();
        assert_eq!(
            orange, 5,
            "the dragged range renders with the orange background"
        );
    }

    #[test]
    fn live_activity_follows_last_message_in_transcript() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id;
        let history = vec![history_message(&thread_id, 1)];
        let mut state = test_state(home.path(), &store, history);

        state.running = true;
        let lines = buffer_lines(&render_state(&state, 100, 30));
        let user_row = lines
            .iter()
            .position(|line| line.contains("message 01"))
            .expect("user message rendered");
        let thinking_row = lines
            .iter()
            .position(|line| line.contains("Thinking"))
            .expect("thinking spinner in transcript");
        assert!(
            thinking_row > user_row,
            "thinking renders after the user message, not above the composer"
        );

        state.tool_lines.push(ToolLine {
            id: None,
            label: "shell cargo test".into(),
            status: ToolStatus::Running,
        });
        state.streaming_text = "partial answer".into();
        let lines = buffer_lines(&render_state(&state, 100, 30));
        let user_row = lines
            .iter()
            .position(|line| line.contains("message 01"))
            .expect("user message rendered");
        let tool_row = lines
            .iter()
            .position(|line| line.contains("cargo test"))
            .expect("tool line in transcript");
        let stream_row = lines
            .iter()
            .position(|line| line.contains("partial answer"))
            .expect("streaming text in transcript");
        assert!(
            user_row < tool_row && tool_row < stream_row,
            "tools and streaming follow the user message in order"
        );
        assert!(
            !lines.iter().any(|line| line.contains("Working [")),
            "the status bar no longer shows a Working spinner"
        );
    }

    #[test]
    fn queued_turn_renders_queued_status_instead_of_thinking() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        let history = vec![history_message(&thread_id, 1)];
        state.history = history;
        let (command_sender, _command_receiver) = tokio::sync::mpsc::unbounded_channel();

        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnQueued {
                thread_id: thread_id.clone(),
                provider: ProviderId::Codex,
            },
            &command_sender,
        );
        assert_eq!(state.queued_provider, Some(ProviderId::Codex));
        assert!(state.running);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("queued for codex"));
        let lines = buffer_lines(&render_state(&state, 100, 30));
        assert!(lines.iter().any(|line| line.contains("Queued for codex")));
        assert!(!lines.iter().any(|line| line.contains("Thinking")));

        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnStarted { thread_id },
            &command_sender,
        );
        assert_eq!(state.queued_provider, None);
    }

    #[test]
    fn assistant_messages_render_basic_markdown() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![MessageRow {
            id: 1,
            thread_id: state.thread.id.clone(),
            turn: 1,
            role: "assistant".into(),
            provider: Some("codex".into()),
            model: Some("m".into()),
            text: "# Title\n\n- **one** with `code`\n\n```rust\nlet x = 1;\n```".into(),
            created_at: String::new(),
        }];
        let buffer = render_state(&state, 80, 30);
        let lines = buffer_lines(&buffer);
        let text = lines.join("\n");
        assert!(text.contains("Title"), "heading stripped: {text}");
        assert!(!text.contains('#'), "heading marker removed: {text}");
        assert!(
            text.contains("• one with code"),
            "inline markers stripped: {text}"
        );
        assert!(text.contains("let x = 1;"), "code body visible: {text}");
        assert!(!text.contains("```"), "fence markers removed: {text}");
        let code_row = lines
            .iter()
            .position(|line| line.contains("let x = 1;"))
            .expect("code row");
        assert!(
            (0..buffer.area.width).any(|x| buffer.get(x, code_row as u16).bg == COLORS.code_bg),
            "code row carries a tinted background"
        );
    }

    #[test]
    fn live_tool_detail_updates_the_existing_call_id_row() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        apply_turn_event(
            &mut state,
            TurnEvent::ToolStarted {
                id: Some("call-1".into()),
                tool: "read".into(),
                detail: None,
            },
        );
        apply_turn_event(
            &mut state,
            TurnEvent::ToolStarted {
                id: Some("call-1".into()),
                tool: "read".into(),
                detail: Some("/work".into()),
            },
        );
        assert_eq!(state.tool_lines.len(), 1);
        assert_eq!(state.tool_lines[0].label, "read /work");
    }

    #[test]
    fn persisted_tool_history_renders_in_conversation() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id;
        {
            let guard = store.lock().unwrap();
            guard
                .add_message(&thread_id, 1, "user", None, None, "run the tests")
                .unwrap();
            guard
                .add_message(
                    &thread_id,
                    1,
                    "tool",
                    Some("codex"),
                    None,
                    "✓ shell cargo test",
                )
                .unwrap();
            guard
                .add_message(
                    &thread_id,
                    1,
                    "tool",
                    Some("codex"),
                    None,
                    "✗ shell npm build",
                )
                .unwrap();
            guard
                .add_message(
                    &thread_id,
                    1,
                    "assistant",
                    Some("codex"),
                    None,
                    "tests pass",
                )
                .unwrap();
        }
        let history = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let state = test_state(home.path(), &store, history);

        let buffer = render_state(&state, 100, 30);
        let lines = buffer_lines(&buffer);
        let user_row = lines
            .iter()
            .position(|line| line.contains("run the tests"))
            .expect("user message");
        let ok_row = lines
            .iter()
            .position(|line| line.contains("✓ shell cargo test"))
            .expect("succeeded tool");
        let fail_row = lines
            .iter()
            .position(|line| line.contains("✗ shell npm build"))
            .expect("failed tool");
        let reply_row = lines
            .iter()
            .position(|line| line.contains("tests pass"))
            .expect("assistant reply");
        assert!(
            user_row < ok_row && ok_row < fail_row && fail_row < reply_row,
            "tool history stays in conversation order"
        );

        let ok_line: Vec<(u16, u16)> = (0..buffer.area.width)
            .filter(|&x| buffer.get(x, ok_row as u16).symbol() == "✓")
            .map(|x| (x, ok_row as u16))
            .collect();
        assert!(!ok_line.is_empty());
        assert_eq!(
            buffer.get(ok_line[0].0, ok_line[0].1).fg,
            COLORS.success,
            "succeeded tool renders green"
        );
        let fail_cell = (0..buffer.area.width)
            .find(|&x| buffer.get(x, fail_row as u16).symbol() == "✗")
            .expect("marker");
        assert_eq!(
            buffer.get(fail_cell, fail_row as u16).fg,
            COLORS.error,
            "failed tool renders red"
        );
    }

    #[test]
    fn diff_messages_render_with_diff_colors() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "test".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id;
        {
            let guard = store.lock().unwrap();
            guard
                .add_message(&thread_id, 1, "user", None, None, "edit the file")
                .unwrap();
            guard
                .add_message(&thread_id, 1, "assistant", Some("codex"), None, "edited")
                .unwrap();
            guard
                .add_message(&thread_id, 1, "diff", None, None, "diff --git a/notes.txt b/notes.txt\nindex 123..456 100644\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-old line\n+new line\n")
                .unwrap();
        }
        let history = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let state = test_state(home.path(), &store, history);

        let buffer = render_state(&state, 100, 30);
        let lines = buffer_lines(&buffer);
        let find_row = |needle: &str| {
            lines
                .iter()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("{needle} rendered"))
        };
        let header_row = find_row("• Edited notes.txt (+1 -1)");
        let added_row = find_row("+new line");
        let removed_row = find_row("-old line");
        let reply_row = find_row("edited");
        assert!(
            reply_row < header_row && header_row < added_row,
            "the diff block renders after the reply, in conversation order"
        );
        let added_cell = (0..buffer.area.width)
            .find(|&x| buffer.get(x, added_row as u16).symbol() == "+")
            .unwrap();
        let removed_cell = (0..buffer.area.width)
            .find(|&x| buffer.get(x, removed_row as u16).symbol() == "-")
            .unwrap();
        assert_eq!(
            buffer.get(added_cell, added_row as u16).fg,
            COLORS.success,
            "added lines render green"
        );
        assert_eq!(
            buffer.get(removed_cell, removed_row as u16).fg,
            COLORS.error,
            "removed lines render red"
        );
        assert_eq!(
            buffer.get(0, added_row as u16).bg,
            ratatui::style::Color::Rgb(33, 58, 43),
            "added rows carry the tinted background"
        );
        assert_eq!(
            buffer.get(0, removed_row as u16).bg,
            ratatui::style::Color::Rgb(74, 34, 29),
            "removed rows carry the tinted background"
        );
    }

    #[test]
    fn worker_failure_without_a_commit_marks_the_task_failed() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let worker_id = state.thread.id.clone();
        {
            let guard = store.lock().unwrap();
            guard
                .create_orchestration_run(
                    "run-failure",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                )
                .unwrap();
            guard
                .add_orchestration_task(
                    "task-failure",
                    "run-failure",
                    1,
                    "worker task",
                    ProviderId::Codex,
                    "model",
                    "prompt",
                    Some("/tmp/worktree"),
                    Some("baton/run-failure/worker-task"),
                    None,
                    Some(&worker_id),
                    "completed",
                    None,
                    None,
                    "now",
                    Some("now"),
                    None,
                    None,
                    None,
                )
                .unwrap();
            guard
                .finish_orchestration_run("run-failure", "completed")
                .unwrap();
        }
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id: worker_id.clone(),
                ok: false,
                error: Some("boom".to_string()),
                phase: TurnPhase::Failed,
            },
            &engine_command_sender,
        );
        let task = store
            .lock()
            .unwrap()
            .orchestration_task_for_thread(&worker_id)
            .unwrap()
            .unwrap();
        assert_eq!(task.status, "failed");
        assert_eq!(task.error.as_deref(), Some("boom"));
        assert_eq!(
            store.lock().unwrap().list_orchestration_runs(10).unwrap()[0].status,
            "failed"
        );

        let worker2 = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "worker with commit".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        {
            let guard = store.lock().unwrap();
            guard
                .create_orchestration_run(
                    "run-success",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                )
                .unwrap();
            guard
                .add_orchestration_task(
                    "task-success",
                    "run-success",
                    1,
                    "committed worker",
                    ProviderId::Codex,
                    "model",
                    "prompt",
                    Some("/tmp/worktree"),
                    Some("baton/run-success/worker-task"),
                    Some("old-commit"),
                    Some(&worker2.id),
                    "completed",
                    Some("old answer"),
                    None,
                    "now",
                    Some("now"),
                    None,
                    None,
                    None,
                )
                .unwrap();
            guard
                .mark_orchestration_task_merged("task-success", "merged")
                .unwrap();
            guard
                .mark_orchestration_task_pr("task-success", "https://example.test/pr/2")
                .unwrap();
            guard
                .finish_orchestration_run("run-success", "completed")
                .unwrap();
        }
        record_worker_followup(
            &mut state,
            &store,
            &worker2.id,
            false,
            Some("follow-up failed"),
            TurnPhase::Failed,
        );
        let task = store
            .lock()
            .unwrap()
            .orchestration_task_for_thread(&worker2.id)
            .unwrap()
            .unwrap();
        assert_eq!(task.status, "completed", "a prior commit is still valid");
        assert_eq!(task.commit_sha.as_deref(), Some("old-commit"));
        assert!(task.error.is_none());
        assert!(task.merged_at.is_some());
        assert!(task.pr_url.is_some());
    }

    #[test]
    fn worker_followup_commits_and_updates_the_orchestration_task() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str], cwd: &std::path::Path| {
            let output = std::process::Command::new("git")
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
        };
        git(&["init", "-q"], repo.path());
        git(&["config", "user.email", "test@test"], repo.path());
        git(&["config", "user.name", "test"], repo.path());
        std::fs::write(repo.path().join("base.txt"), "base\n").unwrap();
        git(&["add", "."], repo.path());
        git(&["commit", "-q", "-m", "init"], repo.path());
        let repo_root = crate::worktree::repo_root(repo.path()).unwrap();

        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let worktree =
            crate::worktree::create(home.path(), &repo_root, "run-followup", "worker task")
                .unwrap();
        let worker = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "worker".to_string(),
                cwd: worktree.path.to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: Some("model".to_string()),
            })
            .unwrap();
        {
            let guard = store.lock().unwrap();
            guard
                .create_orchestration_run(
                    "run-followup",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                )
                .unwrap();
            guard
                .add_orchestration_task(
                    "task-followup",
                    "run-followup",
                    1,
                    "worker task",
                    ProviderId::Codex,
                    "model",
                    "prompt",
                    Some(&worktree.path.to_string_lossy()),
                    Some(&worktree.branch),
                    Some("old-commit"),
                    Some(&worker.id),
                    "needs_input",
                    Some("BATON_QUESTION: old answer"),
                    None,
                    "now",
                    Some("now"),
                    None,
                    None,
                    None,
                )
                .unwrap();
            guard
                .mark_orchestration_task_merged("task-followup", "merged")
                .unwrap();
            guard
                .mark_orchestration_task_pr("task-followup", "https://example.test/pr/1")
                .unwrap();
            guard
                .finish_orchestration_run("run-followup", "needs_input")
                .unwrap();
            guard
                .add_message(
                    &worker.id,
                    1,
                    "assistant",
                    Some("codex"),
                    None,
                    "updated answer",
                )
                .unwrap();
        }
        std::fs::write(worktree.path.join("followup.txt"), "new work\n").unwrap();

        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread = worker.clone();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id: worker.id.clone(),
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &engine_command_sender,
        );

        let task = store
            .lock()
            .unwrap()
            .orchestration_task_for_thread(&worker.id)
            .unwrap()
            .unwrap();
        assert_eq!(task.status, "completed");
        assert_eq!(task.text.as_deref(), Some("updated answer"));
        assert_eq!(task.commit_sha.as_deref().map(str::len), Some(40));
        assert!(task.merged_at.is_none(), "new work clears the merge marker");
        assert!(task.pr_url.is_none(), "new work must be shipped again");
        assert_eq!(
            task.review_status.as_deref(),
            Some(crate::orchestrate::REVIEW_PENDING),
            "new work must be reviewed again"
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .find_orchestration_runs("run-followup")
                .unwrap()
                .into_iter()
                .find(|run| run.id == "run-followup")
                .unwrap()
                .status,
            "needs_review",
            "a new commit waits for a fresh review"
        );
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("worker follow-up recorded"),
            "notice: {:?}",
            state.notice
        );
        assert_eq!(
            store.lock().unwrap().list_orchestration_runs(10).unwrap()[0].status,
            "needs_review"
        );

        {
            let guard = store.lock().unwrap();
            guard
                .mark_orchestration_task_merged("task-followup", "merged")
                .unwrap();
            guard
                .mark_orchestration_task_pr("task-followup", "https://example.test/pr/1")
                .unwrap();
            guard
                .add_message(
                    &worker.id,
                    2,
                    "assistant",
                    Some("codex"),
                    None,
                    "BATON_QUESTION: choose the follow-up path?",
                )
                .unwrap();
        }
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id: worker.id.clone(),
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &engine_command_sender,
        );
        let task = store
            .lock()
            .unwrap()
            .orchestration_task_for_thread(&worker.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            task.status, "needs_input",
            "a second question keeps the gate"
        );
        assert_eq!(
            task.text.as_deref(),
            Some("BATON_QUESTION: choose the follow-up path?")
        );
        assert!(
            task.merged_at.is_some(),
            "a question without new work preserves the merge marker"
        );
        assert!(
            task.pr_url.is_some(),
            "a question without new work preserves the PR marker"
        );
        assert_eq!(
            store.lock().unwrap().list_orchestration_runs(10).unwrap()[0].status,
            "needs_input"
        );
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("worker question recorded"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn multi_args_parse_worktree_flag_and_dedupe_providers() {
        let parsed = parse_multi_args(&[
            "--worktrees".to_string(),
            "codex".to_string(),
            "opencode".to_string(),
            "codex".to_string(),
            "compare".to_string(),
            "notes".to_string(),
        ])
        .unwrap();
        assert!(parsed.worktrees);
        assert_eq!(
            parsed.providers,
            vec![ProviderId::Codex, ProviderId::OpenCode]
        );
        assert_eq!(parsed.prompt, "compare notes");

        let live = parse_multi_args(&[
            "codex".to_string(),
            "claude".to_string(),
            "compare".to_string(),
        ])
        .unwrap();
        assert!(!live.worktrees);
        assert_eq!(live.providers, vec![ProviderId::Codex, ProviderId::Claude]);

        assert!(parse_multi_args(&[]).is_err());
        assert!(parse_multi_args(&["--worktrees".to_string()]).is_err());
        assert!(parse_multi_args(&["codex".to_string()]).is_err());
    }

    #[test]
    fn multi_worktree_plan_has_one_task_per_provider() {
        let plan = multi_worktree_plan(&[ProviderId::Codex, ProviderId::Claude], "compare the API");
        assert_eq!(plan.tasks.len(), 2);
        assert_eq!(plan.tasks[0].provider, "codex");
        assert_eq!(plan.tasks[0].prompt, "compare the API");
        assert_eq!(plan.tasks[1].provider, "claude");
        assert_eq!(
            plan.summary.as_deref(),
            Some("multi fan-out across isolated worktrees")
        );
    }

    #[test]
    fn multi_worktree_plan_file_round_trips() {
        let path = write_multi_worktree_plan(
            &[ProviderId::Codex, ProviderId::OpenCode],
            "compare the API",
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let plan = crate::orchestrate::parse_plan(&text, 4).unwrap();
        assert_eq!(plan.tasks.len(), 2);
        assert_eq!(plan.tasks[0].provider, "codex");
        assert_eq!(plan.tasks[1].provider, "opencode");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn multi_worktrees_requires_git_and_uses_the_dirty_guard() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/multi --worktrees codex claude compare notes",
        );
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("needs a git repository"),
            "notice: {:?}",
            state.notice
        );
        assert!(!state.orchestration_pending);
        assert!(state.multi.is_none());

        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(output.status.success());
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.path().join("tracked.txt"), "dirty\n").unwrap();
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/multi --worktrees codex claude compare notes",
        );
        assert!(
            matches!(state.overlay, Overlay::DirtyConfirm { .. }),
            "dirty source must ask before multi worktrees"
        );
        assert!(!state.orchestration_pending);
        assert!(state.multi.is_none());
    }

    #[test]
    fn multi_command_persists_parallel_threads() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        state.apply_permission_mode(&store, PermissionMode::Plan);

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/multi codex opencode compare notes",
        );

        let mut submitted = Vec::new();
        while let Ok(command) = engine_command_receiver.try_recv() {
            if let EngineCommand::Submit {
                thread_id, text, ..
            } = command
            {
                submitted.push((thread_id, text));
            }
        }
        assert_eq!(submitted.len(), 2, "one submit per provider");
        assert!(submitted.iter().all(|(_, text)| text == "compare notes"));
        let multi = state.multi.as_ref().expect("multi view opens");
        assert_eq!(multi.children.len(), 2);
        assert!(multi
            .children
            .iter()
            .all(|child| child.status == MultiStatus::Running));
        for (thread_id, _) in &submitted {
            let thread = store.lock().unwrap().get_thread(thread_id).unwrap();
            assert!(
                thread.is_some(),
                "parallel thread {thread_id} must be persisted before submit"
            );
            assert_eq!(
                thread.unwrap().permission_mode,
                PermissionMode::Plan,
                "parallel threads inherit the active mode"
            );
        }
    }

    #[test]
    fn copy_command_selects_the_requested_assistant_reply() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        state.history = vec![
            MessageRow {
                id: 1,
                thread_id: thread_id.clone(),
                turn: 1,
                role: "assistant".into(),
                provider: None,
                model: None,
                text: "older reply".into(),
                created_at: String::new(),
            },
            MessageRow {
                id: 2,
                thread_id,
                turn: 2,
                role: "assistant".into(),
                provider: None,
                model: None,
                text: "newer reply".into(),
                created_at: String::new(),
            },
        ];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/copy 2");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("copied assistant reply 2"));
        handle_command(&mut state, &store, &engine_command_sender, "/copy 3");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("no assistant reply at position 3"));
    }

    #[test]
    fn skills_picker_inserts_skill_tokens_at_token_boundaries() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Codex;
        state.thread.session_mode = SessionMode::Single;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        state.input = "summarize".into();
        state.input_cursor = state.input.chars().count();
        state.overlay = Overlay::SkillsPicker {
            selected: 0,
            skills: vec![("review".into(), "codex".into())],
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "summarize $review ");
        assert_eq!(state.input_cursor, state.input.chars().count());
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.notice.as_deref(), Some("inserted $review (codex)"));

        state.thread.current_provider = ProviderId::Claude;
        state.set_input("explain this".into());
        state.overlay = Overlay::SkillsPicker {
            selected: 0,
            skills: vec![("brainstorm".into(), "claude".into())],
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "explain this $brainstorm ");
        assert_eq!(state.input_cursor, state.input.chars().count());
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(
            state.notice.as_deref(),
            Some("inserted $brainstorm (claude)")
        );
    }

    #[test]
    fn skills_picker_warns_when_source_or_mode_needs_switching() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Codex;
        state.thread.session_mode = SessionMode::Single;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.overlay = Overlay::SkillsPicker {
            selected: 0,
            skills: vec![("brainstorm".into(), "claude".into())],
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("switch to claude before sending"));

        state.set_input(String::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        state.overlay = Overlay::SkillsPicker {
            selected: 0,
            skills: vec![("review".into(), "codex".into())],
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("/orchestrate off before sending"));
    }

    #[test]
    fn skills_picker_rejects_reserved_and_unsafe_names_and_keeps_the_picker_open() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Codex;
        state.thread.session_mode = SessionMode::Single;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.overlay = Overlay::SkillsPicker {
            selected: 0,
            skills: vec![("memories".into(), "codex".into())],
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(matches!(state.overlay, Overlay::SkillsPicker { .. }));
        assert!(state.input.is_empty());
        assert_eq!(
            state.notice.as_deref(),
            Some("skill name $memories is reserved")
        );

        state.overlay = Overlay::SkillsPicker {
            selected: 0,
            skills: vec![("bad\n\u{1b}]0;spoof".into(), "codex".into())],
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(matches!(state.overlay, Overlay::SkillsPicker { .. }));
        assert!(state.input.is_empty());
        assert_eq!(
            state.notice.as_deref(),
            Some("skill name cannot be inserted")
        );
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert_eq!(text.lines().filter(|line| line.contains("bad")).count(), 1);
        assert!(text.contains("bad\u{fffd}\u{fffd}]0;spoof"), "{text}");
    }

    #[test]
    fn skills_picker_window_follows_selection_past_eight() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::SkillsPicker {
            selected: 9,
            skills: (0..10)
                .map(|index| (format!("skill-{index}"), "codex".into()))
                .collect(),
        };
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("skills (10) · 10/10"), "{text}");
        assert!(text.contains("❯ skill-9 (codex)"), "{text}");
        assert_eq!(text.lines().filter(|line| line.contains('❯')).count(), 1);
        assert!(!text.contains("skill-0 (codex)"), "{text}");
        assert!(text.contains("enter insert"), "{text}");

        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        match state.overlay {
            Overlay::SkillsPicker { selected, .. } => assert_eq!(selected, 0),
            _ => panic!("expected skills picker"),
        }
    }

    #[test]
    fn skills_picker_visible_window_fits_a_short_terminal() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::SkillsPicker {
            selected: 9,
            skills: (0..10)
                .map(|index| (format!("skill-{index}"), "codex".into()))
                .collect(),
        };
        let text = buffer_lines(&render_state(&state, 80, 16)).join("\n");
        assert!(text.contains("skill-9 (codex)"), "{text}");
        assert_eq!(text.lines().filter(|line| line.contains('❯')).count(), 1);
    }

    #[test]
    fn skill_tokens_submit_as_messages_instead_of_slash_commands() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Claude;
        state.thread.session_mode = SessionMode::Single;
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        state.set_input("$review this change".into());
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        match engine_command_receiver
            .try_recv()
            .expect("skill prompt submits")
        {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "$review this change"),
            _ => panic!("expected submit"),
        }
        assert!(
            !state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("unknown command"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn multi_view_tracks_children_and_opens_the_selected_thread() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let child = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "parallel child".into(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        state.multi = Some(MultiView {
            prompt: "compare notes".into(),
            selected: 0,
            children: vec![MultiChild {
                thread_id: child.id.clone(),
                provider: ProviderId::Codex,
                status: MultiStatus::Running,
                reply: String::new(),
                error: None,
            }],
        });
        apply_turn_event_for_thread(
            &mut state,
            child.id.clone(),
            TurnEvent::TextDelta {
                text: "partial".into(),
            },
        );
        assert_eq!(state.multi.as_ref().unwrap().children[0].reply, "partial");
        store
            .lock()
            .unwrap()
            .add_message(
                &child.id,
                1,
                "assistant",
                Some("codex"),
                None,
                "final answer",
            )
            .unwrap();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id: child.id.clone(),
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &engine_command_sender,
        );
        let multi = state.multi.as_ref().unwrap();
        assert_eq!(multi.children[0].status, MultiStatus::Done);
        assert_eq!(multi.children[0].reply, "final answer");
        let rendered = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(rendered.contains("multi"), "merged view: {rendered}");
        assert!(rendered.contains("codex"), "provider row: {rendered}");
        assert!(
            rendered.contains("final answer"),
            "reply preview: {rendered}"
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert!(state.multi.is_none());
        assert_eq!(state.thread.id, child.id);
        assert!(state
            .history
            .iter()
            .any(|message| message.text == "final answer"));
    }

    #[test]
    fn shift_enter_inserts_a_newline_instead_of_submitting() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode, modifiers: KeyModifiers| KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };

        state.set_input("first".into());
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter, KeyModifiers::SHIFT),
        );
        state.set_input(format!("{}second", state.input));
        assert_eq!(state.input, "first\nsecond");
        assert!(
            engine_command_receiver.try_recv().is_err(),
            "shift+enter must not submit"
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter, KeyModifiers::empty()),
        );
        assert_eq!(state.input, "", "plain enter still submits");
        let command = engine_command_receiver.try_recv().expect("submit command");
        match command {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "first\nsecond"),
            _ => panic!("expected a submit command"),
        }
    }

    #[test]
    fn composer_cursor_moves_and_edits_mid_string() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };

        state.set_input("abc".into());
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Left),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('X')),
        );
        assert_eq!(state.input, "abXc");
        assert_eq!(state.input_cursor, 3);

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Home),
        );
        assert_eq!(state.input_cursor, 0);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Delete),
        );
        assert_eq!(state.input, "bXc");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::End),
        );
        assert_eq!(state.input_cursor, 3);
    }

    #[test]
    fn multiline_composer_renders_every_line_and_maps_mouse_rows() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.set_input("line one\nline two".into());

        let buffer = render_state(&state, 100, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("line one"));
        assert!(text.contains("line two"));

        let layout = state.input_layout.borrow().clone();
        assert_eq!(layout.len(), 2, "both logical lines register a mouse row");
        let second = &layout[1];
        let mouse = |kind: crossterm::event::MouseEventKind, column: u16, row: u16| {
            crossterm::event::MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::empty(),
            }
        };
        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                second.screen_x_start,
                second.screen_y,
            ),
        );
        handle_mouse(
            &mut state,
            mouse(
                crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
                second.screen_x_start + 4,
                second.screen_y,
            ),
        );
        assert_eq!(
            state.selection,
            Some((9, 13)),
            "the second line maps to the absolute char range"
        );
    }

    fn review_diff_message(thread_id: &str) -> MessageRow {
        MessageRow {
            id: 90,
            thread_id: thread_id.to_string(),
            turn: 1,
            role: "diff".to_string(),
            provider: None,
            model: None,
            text: "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,3 @@\n context\n-old line\n+new line\n+another line\n".to_string(),
            created_at: String::new(),
        }
    }

    #[test]
    fn review_mode_sends_line_anchored_notes() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![review_diff_message(&state.thread.id)];
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        let review = state.review.as_ref().expect("review opens");
        assert_eq!(
            review.rows.len(),
            4,
            "review keeps context and changed rows"
        );
        assert_eq!(
            review
                .rows
                .iter()
                .filter(|row| row.added || row.removed)
                .count(),
            3
        );
        assert_eq!(
            review.rows[review.selected].text, "old line",
            "selection starts on the first change"
        );

        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('n')),
        );
        for character in "fix this".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                key(KeyCode::Char(character)),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let review = state.review.as_ref().expect("review stays open");
        assert_eq!(review.notes.len(), 1);
        assert_eq!(review.notes[0].path, "src/lib.rs");
        assert_eq!(review.notes[0].line, 2);
        assert!(review.notes[0].added);
        assert_eq!(review.notes[0].body, "fix this");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('s')),
        );
        assert!(state.review.is_none(), "sending closes review");
        match engine_command_receiver.try_recv().expect("submit") {
            EngineCommand::Submit { text, .. } => {
                assert!(text.contains("File: src/lib.rs"));
                assert!(text.contains("Line: 2"));
                assert!(text.contains("Change: added"));
                assert!(text.contains("User comment: \"fix this\""));
            }
            _ => panic!("expected submit"),
        }
        let fingerprint = diff_render::fingerprint(&review_diff_message(&state.thread.id).text);
        assert!(
            store
                .lock()
                .unwrap()
                .list_unsent_review_notes(&state.thread.id, 1, &fingerprint)
                .unwrap()
                .is_empty(),
            "sending marks notes delivered so reopen cannot resend them"
        );
    }

    #[test]
    fn review_notes_stay_anchored_to_changed_lines() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![review_diff_message(&state.thread.id)];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        let key = |code| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(&mut state, &store, &engine_command_sender, key(KeyCode::Up));
        assert!(
            !state.review.as_ref().unwrap().rows[state.review.as_ref().unwrap().selected].added
        );
        assert!(
            !state.review.as_ref().unwrap().rows[state.review.as_ref().unwrap().selected].removed
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('n')),
        );
        assert!(state.review.as_ref().unwrap().note_input.is_none());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("added or removed"));
    }

    #[test]
    fn review_file_navigation_jumps_between_paths() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![MessageRow {
            id: 91,
            thread_id: state.thread.id.clone(),
            turn: 1,
            role: "diff".into(),
            provider: None,
            model: None,
            text: "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old a\n+new a\ndiff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1 +1 @@\n-old b\n+new b\n".into(),
            created_at: String::new(),
        }];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        let review = state.review.as_ref().unwrap();
        assert_eq!(review.rows[review.selected].path, "src/a.rs");
        let key = |code| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char(']')),
        );
        assert_eq!(
            state.review.as_ref().unwrap().rows[state.review.as_ref().unwrap().selected].path,
            "src/b.rs"
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('[')),
        );
        assert_eq!(
            state.review.as_ref().unwrap().rows[state.review.as_ref().unwrap().selected].path,
            "src/a.rs"
        );
    }

    #[test]
    fn review_notes_restore_on_reopen_and_delete_persists() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let diff = review_diff_message(&state.thread.id);
        state.history = vec![diff.clone()];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };

        handle_command(&mut state, &store, &engine_command_sender, "/review");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('n')),
        );
        for character in "persist me".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                key(KeyCode::Char(character)),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let fingerprint = diff_render::fingerprint(&diff.text);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_unsent_review_notes(&state.thread.id, 1, &fingerprint)
                .unwrap()
                .len(),
            1,
            "adding a note persists it before sending"
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        let review = state.review.as_ref().expect("review reopens");
        assert_eq!(review.notes.len(), 1);
        assert_eq!(review.notes[0].body, "persist me");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('d')),
        );
        assert!(state.review.as_ref().unwrap().notes.is_empty());
        assert!(
            store
                .lock()
                .unwrap()
                .list_unsent_review_notes(&state.thread.id, 1, &fingerprint)
                .unwrap()
                .is_empty(),
            "deleting a note removes its persisted row"
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        assert!(
            state.review.as_ref().unwrap().notes.is_empty(),
            "deleted notes do not come back on the next reopen"
        );
    }

    #[test]
    fn review_notes_steer_when_a_turn_is_running() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![review_diff_message(&state.thread.id)];
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        state.running = true;
        let thread_id = state.thread.id.clone();
        let review = state.review.as_mut().unwrap();
        let id = store
            .lock()
            .unwrap()
            .add_review_note(
                &thread_id,
                review.turn,
                "src/lib.rs",
                3,
                true,
                "tighten this",
                &review.fingerprint,
            )
            .unwrap();
        review.notes.push(ReviewNote {
            id,
            path: "src/lib.rs".into(),
            line: 3,
            added: true,
            body: "tighten this".into(),
        });
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Char('s'),
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        match engine_command_receiver.try_recv().expect("steer") {
            EngineCommand::Steer { text, .. } => assert!(text.contains("Line: 3")),
            _ => panic!("expected steer"),
        }
    }

    #[test]
    fn review_overlay_renders_rows_and_note_hint() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.history = vec![review_diff_message(&state.thread.id)];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/review");
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("review turn 1"), "header: {text}");
        assert!(text.contains("src/lib.rs:2"), "anchored row: {text}");
        assert!(text.contains("new line"));
        assert!(text.contains("press n on a changed line"));
    }

    #[test]
    fn a_message_while_running_steers_instead_of_queueing() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        state.running = true;
        state.set_input("change direction".into());
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        match engine_command_receiver.try_recv().expect("steer command") {
            EngineCommand::Steer { thread_id, text } => {
                assert_eq!(thread_id, state.thread.id);
                assert_eq!(text, "change direction");
            }
            _ => panic!("expected a steer command"),
        }
        assert!(
            state.queued_messages.is_empty(),
            "a steer is not a queued turn"
        );
    }

    #[test]
    fn rejected_steering_falls_back_to_the_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.running = true;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let thread_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::SteerRejected {
                thread_id,
                text: "follow up".into(),
                reason: "the turn ended before the harness took the message".into(),
            },
            &engine_command_sender,
        );
        assert_eq!(state.queued_messages, vec!["follow up".to_string()]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["follow up".to_string()],
            "a rejected steer is durable"
        );
        assert!(state.notice.as_deref().unwrap_or("").contains("queued"));
    }

    #[test]
    fn pasting_multiline_text_stays_in_the_composer() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        handle_paste(&mut state, "line one\r\nline two");
        assert_eq!(state.input, "line one\nline two");
        assert_eq!(state.input_cursor, "line one\nline two".chars().count());
        assert!(state.queued_messages.is_empty(), "a paste is not a submit");
    }

    #[test]
    fn pasting_at_the_caret_inserts_in_place() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.set_input("hello world".into());
        state.input_cursor = 5;
        handle_paste(&mut state, ", there");
        assert_eq!(state.input, "hello, there world");
        assert_eq!(state.input_cursor, 12);
    }

    #[test]
    fn pasting_a_file_path_keeps_spaces_intact() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        handle_paste(&mut state, "/tmp/a b/c d.txt");
        assert_eq!(state.input, "/tmp/a b/c d.txt");
    }

    #[test]
    fn pasting_into_a_review_note_stays_single_line() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.review = Some(ReviewState {
            turn: 1,
            fingerprint: String::new(),
            rows: Vec::new(),
            selected: 0,
            notes: Vec::new(),
            note_input: Some(String::new()),
        });
        handle_paste(&mut state, "first\nsecond");
        assert!(state.input.is_empty(), "the note editor owns the paste");
        let review = state.review.as_ref().unwrap();
        assert_eq!(review.note_input.as_deref(), Some("first second"));
    }

    #[test]
    fn paste_is_ignored_while_a_picker_is_open() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::SwitchPicker { selected: 0 };
        handle_paste(&mut state, "not a provider");
        assert!(state.input.is_empty());
    }

    #[test]
    fn a_steered_message_is_recallable() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.running = true;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "steer this".into(),
            true,
        );
        assert_eq!(
            state.prompt_history.last().map(String::as_str),
            Some("steer this")
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_prompt_history(&state.thread.cwd)
                .unwrap(),
            vec!["steer this".to_string()],
            "a steered prompt is durable"
        );
    }

    #[test]
    fn a_queued_orchestration_message_is_recallable() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        state.orchestration_pending = true;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "after the run".into(),
            true,
        );
        assert_eq!(
            state.prompt_history.last().map(String::as_str),
            Some("after the run")
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_prompt_history(&state.thread.cwd)
                .unwrap(),
            vec!["after the run".to_string()]
        );
    }

    #[test]
    fn orchestrate_mode_steers_a_running_single_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        state.running = true;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "change direction".into(),
            true,
        );
        match receiver.try_recv().expect("steer command") {
            EngineCommand::Steer { text, .. } => assert_eq!(text, "change direction"),
            _ => panic!("expected a steer command"),
        }
        assert!(state.queued_messages.is_empty());
        assert!(state.notice.as_deref().unwrap_or("").contains("steering"));
    }

    #[test]
    fn orchestrate_mode_queues_a_message_during_a_run() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        state.orchestration_pending = true;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "after the run".into(),
            true,
        );
        assert!(
            receiver.try_recv().is_err(),
            "an orchestration is already live"
        );
        assert_eq!(state.queued_messages, vec!["after the run".to_string()]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["after the run".to_string()],
            "a message typed during a run is durable"
        );
        assert!(state.notice.as_deref().unwrap_or("").contains("queued"));
    }

    #[test]
    fn enter_on_an_empty_composer_sends_the_next_queued_message() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        enqueue_message(&mut state, &store, "queued prompt".into());
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        match receiver.try_recv().expect("queued message is submitted") {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "queued prompt"),
            _ => panic!("expected a submit command"),
        }
        assert!(state.queued_messages.is_empty());
        assert!(store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn enter_on_an_empty_composer_waits_for_a_running_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        enqueue_message(&mut state, &store, "queued prompt".into());
        state.running = true;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert!(receiver.try_recv().is_err(), "the queue waits for the turn");
        assert_eq!(state.queued_messages, vec!["queued prompt".to_string()]);
        assert!(state.notice.as_deref().unwrap_or("").contains("wait"));
    }

    #[test]
    fn rejected_steering_after_the_turn_ends_sends_a_new_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let thread_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::SteerRejected {
                thread_id,
                text: "follow up".into(),
                reason: "the turn ended before the harness took the message".into(),
            },
            &engine_command_sender,
        );
        match receiver.try_recv().expect("a new turn is submitted") {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "follow up"),
            _ => panic!("expected a submit command"),
        }
        assert!(
            state.queued_messages.is_empty(),
            "a steer rejected after the turn ended must not sit in the queue"
        );
        assert!(store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap()
            .is_empty());
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("new message"));
    }

    #[test]
    fn a_rejected_steer_shows_the_harness_reason() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.running = true;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let thread_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::SteerRejected {
                thread_id,
                text: "try again".into(),
                reason: "codex app-server request timed out: turn/steer".into(),
            },
            &engine_command_sender,
        );
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(
            notice.contains("codex app-server request timed out"),
            "the notice carries the harness reason: {notice}"
        );
        assert!(notice.contains("queued"));
    }

    #[test]
    fn a_second_submit_for_the_same_thread_falls_back_to_the_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let thread_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnRejected {
                thread_id: thread_id.clone(),
                text: "second".into(),
                reason: "a turn is already running for this thread".into(),
                retry: false,
            },
            &engine_command_sender,
        );
        assert_eq!(state.queued_messages, vec!["second".to_string()]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["second".to_string()]
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("already running"));

        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnRejected {
                thread_id: thread_id.clone(),
                text: "retry".into(),
                reason: "a turn is already running for this thread".into(),
                retry: true,
            },
            &engine_command_sender,
        );
        assert_eq!(state.queued_messages, vec!["second".to_string()]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["second".to_string()]
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("retry not queued"));
    }

    #[test]
    fn status_command_summarizes_phase_goal_and_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.apply_permission_mode(&store, PermissionMode::Plan);
        state.set_goal_state(&store, Some("ship".into()), true);
        enqueue_message(&mut state, &store, "later".into());
        let lifecycle = AdapterLifecycle::new();
        lifecycle.starting("thread-1");
        lifecycle.turn_running("thread-1");
        state
            .adapter_lifecycles
            .insert(ProviderId::Codex, lifecycle);
        {
            let guard = store.lock().unwrap();
            guard
                .start_turn_record(&state.thread.id, 1, ProviderId::Codex, Some("m"))
                .unwrap();
            guard
                .finish_turn_record(&state.thread.id, 1, TurnPhase::Failed, Some("boom"))
                .unwrap();
        }
        handle_command(&mut state, &store, &engine_command_sender, "/status");
        let notice = state.notice.clone().unwrap_or_default();
        assert!(notice.contains("provider: claude"));
        assert!(notice.contains("mode: plan"));
        assert!(notice.contains("goal: ship (paused)"));
        assert!(notice.contains("turns: 1"));
        assert!(notice.contains("turn: 1 failed"));
        assert!(notice.contains("error: boom"));
        assert!(notice.contains("queue: 1 waiting"));
        assert!(
            notice.contains("adapters: codex=turn-running(thread-1)"),
            "adapter lifecycle missing from status: {notice}"
        );
    }

    #[test]
    fn status_command_warns_about_open_turns() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        store
            .lock()
            .unwrap()
            .start_turn_record(&state.thread.id, 1, ProviderId::Codex, Some("m"))
            .unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/status");
        let notice = state.notice.clone().unwrap_or_default();
        assert!(notice.contains("1 running"));
        assert!(notice.contains("may be stale"));
    }

    #[test]
    fn turns_command_lists_durable_phases() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        {
            let guard = store.lock().unwrap();
            guard
                .start_turn_record(&state.thread.id, 1, ProviderId::Codex, Some("m"))
                .unwrap();
            guard
                .finish_turn_record(&state.thread.id, 1, TurnPhase::Completed, None)
                .unwrap();
            guard
                .start_turn_record(&state.thread.id, 2, ProviderId::Codex, Some("m"))
                .unwrap();
        }
        handle_command(&mut state, &store, &engine_command_sender, "/turns");
        let notice = state.notice.clone().unwrap_or_default();
        assert!(notice.contains("turns: 2"));
        assert!(notice.contains("2 running"));
        assert!(notice.contains("1 completed"));
        assert!(notice.contains("may be stale"));
    }

    #[test]
    fn queue_command_lists_and_clears_persisted_messages() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        enqueue_message(&mut state, &store, "first".into());
        enqueue_message(&mut state, &store, "second line\nrest".into());

        handle_command(&mut state, &store, &engine_command_sender, "/queue");
        assert!(matches!(
            state.overlay,
            Overlay::QueuePicker {
                selected: 0,
                clear_armed: false
            }
        ));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("queue · 2 waiting"), "{text}");
        assert!(text.contains("1. first"), "{text}");
        assert!(text.contains("2. second line"), "{text}");
        assert!(!text.contains("rest"), "previews stay on one line");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        handle_command(&mut state, &store, &engine_command_sender, "/queue clear");
        assert!(state.queued_messages.is_empty());
        assert!(store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_successful_turn_pops_the_persisted_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        enqueue_message(&mut state, &store, "follow up".into());
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["follow up".to_string()]
        );

        let thread_id = state.thread.id.clone();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id,
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &engine_command_sender,
        );

        assert!(state.queued_messages.is_empty());
        assert!(store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap()
            .is_empty());
        match engine_command_receiver
            .try_recv()
            .expect("queued message is sent")
        {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "follow up"),
            _ => panic!("expected submit"),
        }
    }

    #[test]
    fn permission_mode_and_goal_persist_and_paused_goals_are_not_injected() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/mode plan");
        let saved = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            saved.permission_mode,
            PermissionMode::Plan,
            "mode persists on the thread"
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/goal ship the fix",
        );
        let saved = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.goal.as_deref(), Some("ship the fix"));
        assert!(!saved.goal_paused);

        handle_command(&mut state, &store, &engine_command_sender, "/goal pause");
        let saved = store
            .lock()
            .unwrap()
            .get_thread(&state.thread.id)
            .unwrap()
            .unwrap();
        assert!(saved.goal_paused, "pause is durable, not just a notice");
        submit(
            &mut state,
            &store,
            &engine_command_sender,
            "while paused".into(),
        );
        match engine_command_receiver.try_recv().expect("submit") {
            EngineCommand::Submit {
                text,
                permission_mode,
                ..
            } => {
                assert_eq!(text, "while paused", "a paused goal must not be injected");
                assert_eq!(permission_mode, PermissionMode::Plan);
            }
            _ => panic!("expected submit"),
        }

        handle_command(&mut state, &store, &engine_command_sender, "/goal resume");
        submit(
            &mut state,
            &store,
            &engine_command_sender,
            "after resume".into(),
        );
        match engine_command_receiver.try_recv().expect("submit") {
            EngineCommand::Submit { text, .. } => {
                assert_eq!(text, "[goal: ship the fix]\nafter resume");
            }
            _ => panic!("expected submit"),
        }
    }

    #[test]
    fn opening_a_thread_restores_its_mode_and_goal() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let other = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "other".into(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        {
            let guard = store.lock().unwrap();
            guard
                .set_thread_permission_mode(&other.id, PermissionMode::BypassPermissions)
                .unwrap();
            guard
                .set_thread_goal(&other.id, Some("other goal"), true)
                .unwrap();
            guard
                .set_thread_session_mode(&other.id, SessionMode::Orchestrate)
                .unwrap();
        }
        state.overlay = Overlay::ThreadPicker {
            selected: 0,
            threads: vec![ThreadChoice {
                full_id: other.id.clone(),
                title: other.title.clone(),
                status: "new".to_string(),
                pinned: false,
            }],
            action: ThreadPickerAction::Open,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert_eq!(state.thread.id, other.id);
        assert_eq!(state.permission_mode, PermissionMode::BypassPermissions);
        assert_eq!(state.goal.as_deref(), Some("other goal"));
        assert!(state.goal_paused);
        assert_eq!(state.thread.session_mode, SessionMode::Orchestrate);
    }

    #[test]
    fn worktree_command_forks_into_an_isolated_checked_out_thread() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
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
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let source_id = state.thread.id.clone();
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        state.thread.session_mode = SessionMode::Orchestrate;
        {
            let guard = store.lock().unwrap();
            guard.set_thread_cwd(&source_id, &state.thread.cwd).unwrap();
            guard
                .set_thread_session_mode(&source_id, SessionMode::Orchestrate)
                .unwrap();
        }
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/worktree");

        assert_ne!(state.thread.id, source_id);
        assert_eq!(state.thread.title, "test (worktree)");
        assert_eq!(state.thread.session_mode, SessionMode::Single);
        assert!(
            state.thread.cwd.contains("/worktrees/"),
            "cwd: {}",
            state.thread.cwd
        );
        assert!(std::path::Path::new(&state.thread.cwd).is_dir());
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("worktree fork"),
            "notice: {:?}",
            state.notice
        );

        let runs = store.lock().unwrap().list_orchestration_runs(10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "completed");
        let tasks = store
            .lock()
            .unwrap()
            .list_orchestration_tasks(&runs[0].id)
            .unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            tasks[0].thread_id.as_deref(),
            Some(state.thread.id.as_str())
        );
        assert_eq!(
            tasks[0].worktree_path.as_deref(),
            Some(state.thread.cwd.as_str())
        );
        assert_eq!(tasks[0].status, "completed");
        assert!(tasks[0].commit_sha.is_none());

        let source_messages = store.lock().unwrap().list_messages(&source_id).unwrap();
        assert!(
            source_messages
                .iter()
                .any(|message| message.text.contains("worktree fork")),
            "source thread records the fork"
        );
        let fork_messages = store
            .lock()
            .unwrap()
            .list_messages(&state.thread.id)
            .unwrap();
        assert!(
            fork_messages
                .iter()
                .any(|message| message.text.contains("next successful turn commits here")),
            "fork thread records the worktree run"
        );
    }

    #[test]
    fn worktree_command_refuses_dirty_and_non_git_sources() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let source_id = state.thread.id.clone();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/worktree");
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("needs a git repository"),
            "notice: {:?}",
            state.notice
        );
        assert_eq!(state.thread.id, source_id);

        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(output.status.success());
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.path().join("tracked.txt"), "dirty\n").unwrap();
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        store
            .lock()
            .unwrap()
            .set_thread_cwd(&source_id, &state.thread.cwd)
            .unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/worktree");
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("uncommitted changes"),
            "notice: {:?}",
            state.notice
        );
        assert_eq!(state.thread.id, source_id);
        let worktrees = home.path().join("worktrees");
        assert!(!worktrees.exists() || std::fs::read_dir(worktrees).unwrap().next().is_none());
    }

    #[test]
    fn recent_thread_notice_only_appears_for_a_new_empty_session() {
        let store = BatonStore::memory().unwrap();
        for title in ["one", "two"] {
            store
                .create_thread(NewThread {
                    title: title.to_string(),
                    cwd: "/work".to_string(),
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
        }
        assert_eq!(
            recent_thread_notice(&store, "/work", "draft", true, false).as_deref(),
            Some("2 recent thread(s) in this folder · /threads to open one")
        );
        assert!(recent_thread_notice(&store, "/work", "draft", true, true).is_none());
        assert!(recent_thread_notice(&store, "/work", "draft", false, false).is_none());
        assert!(recent_thread_notice(&store, "/empty", "draft", true, false).is_none());
    }

    #[test]
    fn thread_picker_renders_the_status_label() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::ThreadPicker {
            selected: 0,
            threads: vec![ThreadChoice {
                full_id: "12345678-full".to_string(),
                title: "fix login".to_string(),
                status: "failed".to_string(),
                pinned: true,
            }],
            action: ThreadPickerAction::Open,
        };
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(
            text.contains("12345678-full  fix login  [failed]  pinned"),
            "{text}"
        );
    }

    #[test]
    fn pin_picker_toggles_without_opening_the_thread() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let current_id = state.thread.id.clone();
        let other = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "pin me".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/pin");
        let (threads, _selected, action) = match &state.overlay {
            Overlay::ThreadPicker {
                threads,
                selected,
                action,
            } => (threads.clone(), *selected, *action),
            _ => panic!("expected a pin picker"),
        };
        assert_eq!(action, ThreadPickerAction::Pin);
        let index = threads
            .iter()
            .position(|choice| choice.full_id == other.id)
            .expect("the new thread is in the pin picker");
        state.overlay = Overlay::ThreadPicker {
            selected: index,
            threads,
            action,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(state.thread.id, current_id, "pin does not open a thread");
        assert!(
            store
                .lock()
                .unwrap()
                .get_thread(&other.id)
                .unwrap()
                .unwrap()
                .pinned
        );
        let Overlay::ThreadPicker {
            selected,
            threads,
            action,
        } = &state.overlay
        else {
            panic!("expected the pin picker to stay open");
        };
        assert_eq!(*action, ThreadPickerAction::Pin);
        assert_eq!(*selected, 0);
        assert_eq!(threads[0].full_id, other.id);
        assert!(threads[0].pinned);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(
            !store
                .lock()
                .unwrap()
                .get_thread(&other.id)
                .unwrap()
                .unwrap()
                .pinned
        );
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin {}", &other.id[..8]),
        );
        assert!(
            store
                .lock()
                .unwrap()
                .get_thread(&other.id)
                .unwrap()
                .unwrap()
                .pinned
        );
    }

    #[test]
    fn thread_picker_window_follows_selection_past_eight() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::ThreadPicker {
            selected: 8,
            threads: (1..=9)
                .map(|index| ThreadChoice {
                    full_id: format!("thread-{index}"),
                    title: format!("thread {index}"),
                    status: "ready".to_string(),
                    pinned: false,
                })
                .collect(),
            action: ThreadPickerAction::Pin,
        };
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(
            text.contains("pin · ctrl+↑/↓ move · enter toggle · esc close"),
            "{text}"
        );
        assert!(text.contains("thread 9"), "{text}");
        assert!(!text.contains("thread 1  "), "{text}");
        assert_eq!(text.matches('❯').count(), 1, "{text}");
    }

    fn files_project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(project.path())
            .status()
            .unwrap();
        assert!(status.success());
        for (path, contents) in files {
            let path = project.path().join(path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, contents).unwrap();
        }
        project
    }

    #[test]
    fn grep_picker_inserts_a_match() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[
            ("src/main.rs", "fn main() {\n    println!(\"hello\");\n}\n"),
            ("README.md", "# hello\n"),
        ]);
        let project_key = crate::files::recent_project_key(project.path().to_str().unwrap());
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/grep hello");
        match &state.overlay {
            Overlay::GrepPicker { loading, .. } => assert!(*loading),
            _ => panic!("expected loading grep picker"),
        }
        finish_grep_picker_load(&mut state);
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("grep \"hello\""), "{text}");
        assert!(text.contains("src/main.rs:2"), "{text}");
        assert!(text.contains("ctrl+o open"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/main.rs:2 ");
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.notice.as_deref(), Some("inserted src/main.rs:2"));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_recent_files(&project_key, 10)
                .unwrap(),
            vec!["src/main.rs".to_string()]
        );
    }

    #[test]
    fn grep_picker_ctrl_o_prepares_editor_launch() {
        let _editor_env = EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[
            ("src/parser.rs", "fn parse() {}\n"),
            ("README.md", "# readme\n"),
        ]);
        let project_key = crate::files::recent_project_key(project.path().to_str().unwrap());
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/grep parse");
        finish_grep_picker_load(&mut state);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );

        let open = state
            .pending_editor_open
            .as_ref()
            .expect("prepared editor launch");
        assert_eq!(open.label, "src/parser.rs:1");
        let target = std::fs::canonicalize(project.path().join("src/parser.rs")).unwrap();
        let target = format!("{}:1", target.display());
        assert_eq!(
            open.command.args.last().map(String::as_str),
            Some(target.as_str())
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.notice.as_deref(), Some("opening src/parser.rs:1"));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_recent_files(&project_key, 10)
                .unwrap(),
            vec!["src/parser.rs".to_string()]
        );
    }

    #[test]
    fn grep_picker_ctrl_o_keeps_the_picker_when_setup_fails() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        let _editor_env = EDITOR_ENV_LOCK.lock().unwrap();
        let visual = std::env::var_os("VISUAL");
        let editor = std::env::var_os("EDITOR");

        std::env::remove_var("VISUAL");
        std::env::remove_var("EDITOR");
        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: String::new(),
            matches: vec![crate::grep::ContentMatch {
                path: "src/parser.rs".into(),
                line: 3,
                text: "fn parse() {}".into(),
            }],
            filtered: vec![0],
            base_query: "parse".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let no_editor_notice = state.notice.clone().unwrap_or_default();

        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: String::new(),
            matches: Vec::new(),
            filtered: Vec::new(),
            base_query: "absent".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let no_match_notice = state.notice.clone().unwrap_or_default();

        if let Some(visual) = visual {
            std::env::set_var("VISUAL", visual);
        } else {
            std::env::remove_var("VISUAL");
        }
        if let Some(editor) = editor {
            std::env::set_var("EDITOR", editor);
        } else {
            std::env::remove_var("EDITOR");
        }

        assert!(matches!(state.overlay, Overlay::GrepPicker { .. }));
        assert!(state.pending_editor_open.is_none());
        assert!(
            no_editor_notice.contains("grep: no editor configured"),
            "{no_editor_notice}"
        );
        assert_eq!(no_match_notice, "grep: no matches");
    }

    #[test]
    fn grep_picker_ctrl_o_waits_for_the_search() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: String::new(),
            matches: Vec::new(),
            filtered: Vec::new(),
            base_query: "parse".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: false,
            loading: true,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        assert!(matches!(
            state.overlay,
            Overlay::GrepPicker { loading: true, .. }
        ));
        assert!(state.pending_editor_open.is_none());
        assert_eq!(
            state.notice.as_deref(),
            Some("grep: wait for the search to finish, then ctrl+o")
        );
    }

    #[test]
    fn grep_picker_parses_search_flags() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[("src/words.txt", "Alpha\nalpha\nalphabet\n")]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/grep --case --word alpha",
        );
        match &state.overlay {
            Overlay::GrepPicker {
                base_query,
                case_sensitive,
                word,
                regex,
                ..
            } => {
                assert_eq!(base_query, "alpha");
                assert!(*case_sensitive);
                assert!(*word);
                assert!(!*regex);
            }
            _ => panic!("expected grep picker"),
        }
        finish_grep_picker_load(&mut state);
        match &state.overlay {
            Overlay::GrepPicker { matches, .. } => {
                assert_eq!(matches.len(), 1);
                assert_eq!(matches[0].line, 2);
                assert_eq!(matches[0].text, "alpha");
            }
            _ => panic!("expected grep picker"),
        }
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("case · word"), "{text}");

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/grep --case-sensitive alpha",
        );
        match &state.overlay {
            Overlay::GrepPicker { case_sensitive, .. } => assert!(*case_sensitive),
            _ => panic!("expected grep picker"),
        }
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/grep --json alpha",
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("unknown flag"),
            "{:?}",
            state.notice
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/grep --bad\u{1b}]0;spoof\u{7} alpha",
        );
        assert!(matches!(state.overlay, Overlay::None));
        let notice = state.notice.clone().unwrap_or_default();
        assert!(notice.contains("unknown flag"), "{notice:?}");
        assert!(!notice.contains('\u{1b}'), "{notice:?}");
        assert!(!notice.contains('\u{7}'), "{notice:?}");
    }

    #[test]
    fn grep_picker_filters_and_escape_resets() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: String::new(),
            matches: vec![
                crate::grep::ContentMatch {
                    path: "src/alpha.rs".into(),
                    line: 3,
                    text: "fn alpha()".into(),
                },
                crate::grep::ContentMatch {
                    path: "src/beta.rs".into(),
                    line: 7,
                    text: "fn beta()".into(),
                },
            ],
            filtered: vec![0, 1],
            base_query: "fn".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for character in "beta".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::GrepPicker { filtered, .. } => assert_eq!(filtered, &vec![1]),
            _ => panic!("expected grep picker"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        match &state.overlay {
            Overlay::GrepPicker { query, .. } => assert!(query.is_empty()),
            _ => panic!("first escape must clear the filter"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn grep_picker_reports_usage_and_no_matches() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/grep");
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state.notice.as_deref().unwrap_or("").contains("--word"),
            "{:?}",
            state.notice
        );

        let project = files_project(&[("src/main.rs", "fn main() {}\n")]);
        state.thread.cwd = project.path().to_string_lossy().to_string();
        handle_command(&mut state, &store, &engine_command_sender, "/grep absent");
        finish_grep_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("no matches for \"absent\""),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn grep_picker_shows_loading_and_ignores_a_superseded_load() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: String::new(),
            matches: Vec::new(),
            filtered: Vec::new(),
            base_query: "hello".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: false,
            loading: true,
            request: 2,
        };
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("searching"), "{text}");
        apply_grep_picker_event(
            &mut state,
            GrepPickerEvent::Loaded {
                request: 1,
                base_query: "hello".into(),
                case_sensitive: false,
                word: false,
                regex: false,
                result: Ok(crate::grep::ContentListing {
                    matches: vec![crate::grep::ContentMatch {
                        path: "stale.rs".into(),
                        line: 1,
                        text: "hello".into(),
                    }],
                    truncated: false,
                }),
            },
        );
        match &state.overlay {
            Overlay::GrepPicker {
                request,
                loading,
                matches,
                ..
            } => {
                assert_eq!(*request, 2);
                assert!(*loading);
                assert!(matches.is_empty());
            }
            _ => panic!("expected the newer grep picker to stay loading"),
        }
        apply_grep_picker_event(
            &mut state,
            GrepPickerEvent::Loaded {
                request: 2,
                base_query: "hello".into(),
                case_sensitive: false,
                word: false,
                regex: false,
                result: Ok(crate::grep::ContentListing {
                    matches: vec![crate::grep::ContentMatch {
                        path: "src/main.rs".into(),
                        line: 2,
                        text: "hello".into(),
                    }],
                    truncated: false,
                }),
            },
        );
        match &state.overlay {
            Overlay::GrepPicker {
                loading, matches, ..
            } => {
                assert!(!*loading);
                assert_eq!(matches.len(), 1);
                assert_eq!(matches[0].path, "src/main.rs");
            }
            _ => panic!("expected grep picker"),
        }
    }

    #[test]
    fn grep_picker_marks_a_truncated_empty_filter_as_loaded_only() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: "absent".into(),
            matches: vec![crate::grep::ContentMatch {
                path: "src/main.rs".into(),
                line: 2,
                text: "needle".into(),
            }],
            filtered: Vec::new(),
            base_query: "needle".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: true,
            loading: false,
            request: 0,
        };
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("0 loaded"), "{text}");
        assert!(text.contains("no matches in the loaded results"), "{text}");
        assert!(!text.contains("· no matches ·"), "{text}");
    }

    #[test]
    fn grep_picker_sanitizes_match_text_and_insertion() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::GrepPicker {
            selected: 0,
            query: "\u{1b}]0;filter\u{7}".into(),
            matches: vec![crate::grep::ContentMatch {
                path: "src/evil\u{1b}]0;spoof\u{7}.rs".into(),
                line: 3,
                text: "needle \u{1b}[2J".into(),
            }],
            filtered: vec![0],
            base_query: "nee\u{1b}[2Jdle".into(),
            case_sensitive: false,
            word: false,
            regex: false,
            truncated: false,
            loading: false,
            request: 0,
        };
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(!text.contains('\u{7}'), "{text}");
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(state.input.contains('\u{fffd}'), "{:?}", state.input);
        assert!(!state.input.contains('\u{1b}'), "{:?}", state.input);
        assert!(!state.input.contains('\u{7}'), "{:?}", state.input);
    }

    #[test]
    fn files_picker_prefers_a_recent_file_and_records_the_pick() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[
            ("README.md", "# readme\n"),
            ("src/Main.rs", "fn main() {}\n"),
        ]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let project_key = crate::files::recent_project_key(project.path().to_str().unwrap());
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/files Main");
        finish_files_picker_load(&mut state);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/Main.rs ");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_recent_files(&project_key, 10)
                .unwrap(),
            vec!["src/Main.rs".to_string()]
        );

        state.set_input(String::new());
        handle_command(&mut state, &store, &engine_command_sender, "/files");
        finish_files_picker_load(&mut state);
        match &state.overlay {
            Overlay::FilesPicker { entries, .. } => {
                assert_eq!(entries.first().map(String::as_str), Some("src/Main.rs"));
            }
            _ => panic!("expected files picker"),
        }
    }

    #[test]
    fn files_picker_inserts_the_selected_path() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[
            ("src/parser.rs", "fn parse() {}\n"),
            ("src/other.rs", "fn other() {}\n"),
            ("README.md", "# readme\n"),
        ]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/files parser");
        match &state.overlay {
            Overlay::FilesPicker { loading, .. } => assert!(*loading),
            _ => panic!("expected loading files picker"),
        }
        finish_files_picker_load(&mut state);
        match &state.overlay {
            Overlay::FilesPicker { entries, .. } => {
                assert_eq!(entries, &vec!["src/parser.rs".to_string()]);
            }
            _ => panic!("expected files picker"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser.rs ");
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state.notice.as_deref().unwrap_or("").contains("inserted"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn files_picker_ctrl_o_prepares_editor_launch() {
        let _editor_env = EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[("src/parser.rs", "fn parse() {}\n")]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let project_key = crate::files::recent_project_key(project.path().to_str().unwrap());
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/files parser:42",
        );
        finish_files_picker_load(&mut state);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );

        let open = state
            .pending_editor_open
            .as_ref()
            .expect("prepared editor launch");
        assert_eq!(open.label, "src/parser.rs:42");
        assert_eq!(
            std::path::Path::new(&open.command.program)
                .file_name()
                .and_then(|name| name.to_str()),
            Some("fake-editor")
        );
        let target = std::fs::canonicalize(project.path().join("src/parser.rs")).unwrap();
        let target = format!("{}:42", target.display());
        assert_eq!(
            open.command.args.last().map(String::as_str),
            Some(target.as_str())
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.notice.as_deref(), Some("opening src/parser.rs:42"));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_recent_files(&project_key, 10)
                .unwrap(),
            vec!["src/parser.rs".to_string()]
        );
    }

    #[test]
    fn files_picker_ctrl_o_keeps_the_picker_when_setup_fails() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[("src/parser.rs", "fn parse() {}\n")]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        let _editor_env = EDITOR_ENV_LOCK.lock().unwrap();
        let visual = std::env::var_os("VISUAL");
        let editor = std::env::var_os("EDITOR");

        std::env::remove_var("VISUAL");
        std::env::remove_var("EDITOR");
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/parser.rs".into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let no_editor_notice = state.notice.clone().unwrap_or_default();

        std::env::set_var("VISUAL", "vim 'unterminated");
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/parser.rs".into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let malformed_notice = state.notice.clone().unwrap_or_default();

        std::env::set_var("VISUAL", "/definitely/missing/baton-editor");
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/parser.rs".into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let missing_editor_notice = state.notice.clone().unwrap_or_default();

        if let Some(visual) = visual.as_ref() {
            std::env::set_var("VISUAL", visual);
        } else {
            std::env::set_var("VISUAL", "vim");
        }
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/missing.rs".into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let missing_file_notice = state.notice.clone().unwrap_or_default();

        let outside = home.path().join("outside.rs");
        std::fs::write(&outside, "fn outside() {}\n").unwrap();
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec![outside.to_string_lossy().to_string()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let outside_notice = state.notice.clone().unwrap_or_default();

        if let Some(visual) = visual {
            std::env::set_var("VISUAL", visual);
        } else {
            std::env::remove_var("VISUAL");
        }
        if let Some(editor) = editor {
            std::env::set_var("EDITOR", editor);
        } else {
            std::env::remove_var("EDITOR");
        }

        assert!(matches!(state.overlay, Overlay::FilesPicker { .. }));
        assert!(state.pending_editor_open.is_none());
        assert!(
            no_editor_notice.contains("no editor configured"),
            "{no_editor_notice}"
        );
        assert!(
            malformed_notice.contains("unclosed quote"),
            "{malformed_notice}"
        );
        assert!(
            missing_editor_notice.contains("is not on PATH"),
            "{missing_editor_notice}"
        );
        assert!(
            missing_file_notice.contains("does not exist"),
            "{missing_file_notice}"
        );
        assert!(
            outside_notice.contains("outside the -C directory"),
            "{outside_notice}"
        );
    }

    #[test]
    fn files_picker_ctrl_o_uses_a_typed_line_target() {
        let _editor_env = EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[("src/parser.rs", "fn parse() {}\n")]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/files parser");
        finish_files_picker_load(&mut state);
        for character in "parser:7".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );

        let open = state
            .pending_editor_open
            .as_ref()
            .expect("prepared editor launch");
        assert_eq!(open.label, "src/parser.rs:7");
        let target = std::fs::canonicalize(project.path().join("src/parser.rs")).unwrap();
        let target = format!("{}:7", target.display());
        assert_eq!(
            open.command.args.last().map(String::as_str),
            Some(target.as_str())
        );
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn files_picker_sanitizes_paths_insertion_and_launch_notices() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let malicious = "src/evil\u{1b}]0;spoof\u{7}.rs";
        let target = state.thread.cwd.clone();
        std::fs::create_dir_all(std::path::Path::new(&target).join("src")).unwrap();
        std::fs::write(
            std::path::Path::new(&target).join(malicious),
            "fn evil() {}\n",
        )
        .unwrap();
        let _editor_env = EDITOR_ENV_LOCK.lock().unwrap();
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: "\u{1b}]0;filter\u{7}".into(),
            entries: vec![malicious.into()],
            filtered: vec![0],
            base_query: malicious.into(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(!text.contains('\u{7}'), "{text}");
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(state.input.contains('\u{fffd}'), "{:?}", state.input);
        assert!(!state.input.contains('\u{1b}'), "{:?}", state.input);
        assert!(!state.input.contains('\u{7}'), "{:?}", state.input);

        state.set_input(String::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec![malicious.into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let open = state
            .pending_editor_open
            .as_ref()
            .expect("sanitized editor launch");
        assert!(!open.label.contains('\u{1b}'), "{:?}", open.label);
        assert!(!open.label.contains('\u{7}'), "{:?}", open.label);
        let notice = state.notice.clone().unwrap_or_default();
        assert!(!notice.contains('\u{1b}'), "{notice:?}");
        assert!(!notice.contains('\u{7}'), "{notice:?}");

        state.pending_editor_open = None;
        let missing = "src/missing\u{1b}]0;spoof\u{7}.rs";
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec![missing.into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        let notice = state.notice.clone().unwrap_or_default();
        assert!(matches!(state.overlay, Overlay::FilesPicker { .. }));
        assert!(!notice.contains('\u{1b}'), "{notice:?}");
        assert!(!notice.contains('\u{7}'), "{notice:?}");
    }

    #[test]
    fn files_picker_ctrl_o_waits_for_the_scan() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: Vec::new(),
            filtered: Vec::new(),
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: true,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        assert!(matches!(
            state.overlay,
            Overlay::FilesPicker { loading: true, .. }
        ));
        assert!(state.pending_editor_open.is_none());
        assert_eq!(
            state.notice.as_deref(),
            Some("files: wait for the scan to finish, then ctrl+o")
        );
    }

    #[test]
    fn files_picker_filters_typed_text_and_escape_resets() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/other.rs".into(), "src/parser.rs".into()],
            filtered: vec![0, 1],
            base_query: String::new(),
            line: Some(12),
            command_line: Some(12),
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for character in "parse".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::FilesPicker { query, .. } => assert_eq!(query, "parse"),
            _ => panic!("expected files picker"),
        }
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("filter \"parse\""), "{text}");
        assert!(text.contains("line 12"), "{text}");
        assert!(text.contains("src/parser.rs"), "{text}");
        assert!(!text.contains("src/other.rs"), "{text}");
        assert!(text.contains("esc clears"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        match &state.overlay {
            Overlay::FilesPicker { query, line, .. } => {
                assert!(query.is_empty());
                assert_eq!(*line, Some(12));
            }
            _ => panic!("first escape must clear the filter"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(matches!(state.overlay, Overlay::None));

        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/other.rs".into(), "src/parser.rs".into()],
            filtered: vec![0, 1],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        for character in "parse".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser.rs ");
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn line_targets_split_from_the_query() {
        assert_eq!(
            split_line_target("parser:42"),
            ("parser".to_string(), Some(42))
        );
        assert_eq!(
            split_line_target(" parser:42 "),
            ("parser".to_string(), Some(42))
        );
        assert_eq!(
            split_line_target("parser:0"),
            ("parser:0".to_string(), None)
        );
        assert_eq!(split_line_target(":42"), (":42".to_string(), None));
        assert_eq!(split_line_target("parser"), ("parser".to_string(), None));
        assert_eq!(split_line_target("a:b.rs"), ("a:b.rs".to_string(), None));
        assert_eq!(
            split_line_target("parser: 12"),
            ("parser".to_string(), Some(12))
        );
        assert_eq!(
            split_line_target("parser : 12"),
            ("parser".to_string(), Some(12))
        );
        assert_eq!(
            split_line_target("parser:007"),
            ("parser".to_string(), Some(7))
        );
        assert_eq!(
            split_line_target("parser:000"),
            ("parser:000".to_string(), None)
        );
        assert_eq!(split_line_target(":12"), (":12".to_string(), None));
        assert_eq!(split_line_target("app\\:12"), ("app:12".to_string(), None));
        assert_eq!(split_line_target("12:30"), ("12".to_string(), Some(30)));
    }

    #[test]
    fn files_picker_inserts_a_line_target() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[("src/parser.rs", "fn parse() {}\n")]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/files parser:42",
        );
        finish_files_picker_load(&mut state);
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("line 42"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser.rs:42 ");
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("src/parser.rs:42"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn files_picker_parses_a_line_target_typed_in_the_filter() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/other.rs".into(), "src/parser/mod.rs".into()],
            filtered: vec![0, 1],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for character in "pmod:12".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::FilesPicker {
                query,
                line,
                filtered,
                ..
            } => {
                assert_eq!(query, "pmod:12");
                assert_eq!(*line, Some(12));
                assert_eq!(filtered, &vec![1]);
            }
            _ => panic!("expected files picker"),
        }
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("filter \"pmod\""), "{text}");
        assert!(text.contains("line 12"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser/mod.rs:12 ");
    }

    #[test]
    fn files_picker_clears_a_typed_line_target_when_the_suffix_is_deleted() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/parser/mod.rs".into()],
            filtered: vec![0],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for character in "pmod:12".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::FilesPicker { line, .. } => assert_eq!(*line, Some(12)),
            _ => panic!("expected files picker"),
        }
        for _ in 0..3 {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::FilesPicker { query, line, .. } => {
                assert_eq!(query, "pmod");
                assert_eq!(*line, None);
            }
            _ => panic!("expected files picker"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser/mod.rs ");
    }

    #[test]
    fn file_row_marks_matches_and_keeps_the_gutter() {
        let base = Style::default().fg(COLORS.muted);
        let line = file_row("❯", "src/parser/mod.rs", "pmod", base);
        let text = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(text, "❯ src/parser/mod.rs");
        assert!(
            line.spans.iter().any(
                |span| span.style.add_modifier.contains(Modifier::UNDERLINED)
                    && span.content.contains('p')
            ),
            "{:?}",
            line.spans
        );
        let unmarked = file_row(" ", "src/parser/mod.rs", "", base);
        assert!(unmarked
            .spans
            .iter()
            .all(|span| !span.style.add_modifier.contains(Modifier::UNDERLINED)));

        let selected = Style::default()
            .fg(COLORS.accent)
            .add_modifier(Modifier::BOLD);
        let selected_line = file_row("❯", "src/parser/mod.rs", "pmod", selected);
        assert!(
            selected_line.spans.iter().any(|span| span
                .style
                .add_modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED)
                && span.content.contains('p')),
            "{:?}",
            selected_line.spans
        );

        let multi = file_row("❯", "src/parser/mod.rs", "pmod rs", selected);
        let underlined = multi
            .spans
            .iter()
            .filter(|span| span.style.add_modifier.contains(Modifier::UNDERLINED))
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(underlined.contains('p'), "{underlined:?}");
        assert!(underlined.contains('r'), "{underlined:?}");

        let entries = vec!["long/path.rs".to_string(), "a.rs".to_string()];
        assert_eq!(files_filter_indices(&entries, "", &[]), vec![0, 1]);
        assert_eq!(files_filter_indices(&entries, "a", &[]), vec![1, 0]);
    }

    #[test]
    fn files_picker_matches_a_subsequence_and_inserts() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/other.rs".into(), "src/parser/mod.rs".into()],
            filtered: vec![0, 1],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for character in "pmod".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::FilesPicker { filtered, .. } => assert_eq!(filtered, &vec![1]),
            _ => panic!("expected files picker"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser/mod.rs ");
    }

    #[test]
    fn files_picker_matches_multiple_fuzzy_tokens() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: vec!["src/other.rs".into(), "src/parser/mod.rs".into()],
            filtered: vec![0, 1],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for character in "pmod rs".chars() {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE),
            );
        }
        match &state.overlay {
            Overlay::FilesPicker { filtered, .. } => assert_eq!(filtered, &vec![1]),
            _ => panic!("expected files picker"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert_eq!(state.input, "src/parser/mod.rs ");
    }

    #[test]
    fn files_picker_scrolls_past_eight_entries() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 9,
            query: String::new(),
            entries: (0..10).map(|index| format!("src/file{index}.rs")).collect(),
            filtered: (0..10).collect(),
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("src/file9.rs"), "{text}");
        assert!(!text.contains("src/file0.rs"), "{text}");
        assert_eq!(text.matches('❯').count(), 1, "{text}");
        assert!(text.contains("❯ src/file9.rs"), "{text}");
        assert!(
            text.contains("files · 10 · enter insert · ctrl+o open · esc close"),
            "{text}"
        );
    }

    #[test]
    fn files_picker_shows_loading_and_ignores_a_cancelled_load() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[("src/parser.rs", "fn parse() {}\n")]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/files");
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("files · loading"), "{text}");
        assert!(text.contains("esc closes"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
        );
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("filter \"p\" · loading"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(matches!(state.overlay, Overlay::None));
        finish_files_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn files_picker_ignores_a_superseded_load() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: Vec::new(),
            filtered: Vec::new(),
            base_query: "first".into(),
            line: Some(12),
            command_line: Some(12),
            recent: Vec::new(),
            truncated: false,
            loading: true,
            request: 2,
        };
        apply_files_picker_event(
            &mut state,
            FilesPickerEvent::Loaded {
                request: 1,
                base_query: "stale".into(),
                result: Ok(crate::files::FileListing {
                    files: vec!["stale.rs".into()],
                    truncated: false,
                    capped: false,
                }),
            },
        );
        match &state.overlay {
            Overlay::FilesPicker {
                base_query,
                loading,
                entries,
                ..
            } => {
                assert_eq!(base_query, "first");
                assert!(*loading);
                assert!(entries.is_empty());
            }
            _ => panic!("expected files picker"),
        }
        apply_files_picker_event(
            &mut state,
            FilesPickerEvent::Loaded {
                request: 2,
                base_query: "second".into(),
                result: Ok(crate::files::FileListing {
                    files: vec!["second.rs".into()],
                    truncated: false,
                    capped: false,
                }),
            },
        );
        match &state.overlay {
            Overlay::FilesPicker {
                base_query,
                line,
                loading,
                entries,
                ..
            } => {
                assert_eq!(base_query, "second");
                assert_eq!(*line, Some(12));
                assert!(!*loading);
                assert_eq!(entries, &vec!["second.rs".to_string()]);
            }
            _ => panic!("expected files picker"),
        }
    }

    #[test]
    fn files_picker_enter_without_rows_warns() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: "zzz".into(),
            entries: vec!["src/parser.rs".into()],
            filtered: Vec::new(),
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: false,
            request: 0,
        };
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(matches!(state.overlay, Overlay::FilesPicker { .. }));
        assert_eq!(state.notice.as_deref(), Some("files: no matches"));
        assert!(state.input.is_empty());
    }

    #[test]
    fn files_picker_keeps_the_cap_warning_while_filtering() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: "parse".into(),
            entries: vec!["src/other.rs".into(), "src/parser.rs".into()],
            filtered: vec![1],
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: true,
            loading: false,
            request: 0,
        };
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("filter \"parse\""), "{text}");
        assert!(text.contains("inventory capped at 20,001"), "{text}");
        assert!(text.contains("rerun /files <query>"), "{text}");
        assert!(!text.contains("rerun /files --ignored <query>"), "{text}");

        state.files_picker_include_ignored = true;
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("rerun /files --ignored <query>"), "{text}");
    }

    #[test]
    fn files_picker_loads_ignored_files_with_a_warning() {
        let home = tempfile::tempdir().unwrap();
        let project = files_project(&[
            ("src/parser.rs", "fn parse() {}\n"),
            (".gitignore", ".env\n"),
            (".env", "TOKEN=secret\n"),
        ]);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = project.path().to_string_lossy().to_string();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/files env");
        finish_files_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("no matches for \"env\""),
            "{:?}",
            state.notice
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/files --ignored env",
        );
        finish_files_picker_load(&mut state);
        assert!(state.files_picker_include_ignored);
        match &state.overlay {
            Overlay::FilesPicker { entries, .. } => {
                assert!(
                    entries.iter().any(|entry| entry == ".env"),
                    "ignored files must be listed: {entries:?}"
                );
            }
            _ => panic!("expected the ignored files picker"),
        }
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("files --ignored matching \"env\""), "{text}");
        assert!(text.contains("ignored files included"), "{text}");
        assert!(text.contains("secrets such as .env"), "{text}");
        assert!(text.contains(".env"), "{text}");

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/files --bad\u{1b}]0;spoof\u{7}",
        );
        assert!(matches!(state.overlay, Overlay::None));
        let notice = state.notice.clone().unwrap_or_default();
        assert!(notice.contains("unknown flag"), "{notice:?}");
        assert!(!notice.contains('\u{1b}'), "{notice:?}");
        assert!(!notice.contains('\u{7}'), "{notice:?}");

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/files --ignored absent\u{1b}]0;spoof\u{7}",
        );
        finish_files_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
        let notice = state.notice.clone().unwrap_or_default();
        assert!(
            notice.contains("files --ignored: no matches for"),
            "{notice:?}"
        );
        assert!(!notice.contains('\u{1b}'), "{notice:?}");
        assert!(!notice.contains('\u{7}'), "{notice:?}");

        state.files_picker_include_ignored = true;
        state.overlay = Overlay::FilesPicker {
            selected: 0,
            query: String::new(),
            entries: Vec::new(),
            filtered: Vec::new(),
            base_query: String::new(),
            line: None,
            command_line: None,
            recent: Vec::new(),
            truncated: false,
            loading: true,
            request: 42,
        };
        apply_files_picker_event(
            &mut state,
            FilesPickerEvent::Loaded {
                request: 42,
                base_query: String::new(),
                result: Ok(crate::files::FileListing {
                    files: Vec::new(),
                    truncated: false,
                    capped: false,
                }),
            },
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("files --ignored: no files here · cache directories are still pruned"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn files_picker_reports_empty_and_missing_directories() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        let project = files_project(&[]);
        state.thread.cwd = project.path().to_string_lossy().to_string();
        handle_command(&mut state, &store, &engine_command_sender, "/files");
        finish_files_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("no files here"),
            "{:?}",
            state.notice
        );

        handle_command(&mut state, &store, &engine_command_sender, "/files pmod:12");
        finish_files_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state.notice.as_deref().unwrap_or("").contains("(line 12)"),
            "{:?}",
            state.notice
        );

        state.thread.cwd = project.path().join("missing").to_string_lossy().to_string();
        handle_command(&mut state, &store, &engine_command_sender, "/files");
        finish_files_picker_load(&mut state);
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("not a directory"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn pin_move_reorders_and_refreshes_the_picker() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut threads = Vec::new();
        for title in ["first", "second", "third"] {
            let thread = store
                .lock()
                .unwrap()
                .create_thread(NewThread {
                    title: title.to_string(),
                    cwd: state.thread.cwd.clone(),
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .lock()
                .unwrap()
                .set_thread_pinned(&thread.id, true)
                .unwrap();
            threads.push(thread);
        }
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin move {} up", &threads[1].id[..8]),
        );
        let display = store
            .lock()
            .unwrap()
            .list_threads_for_path_display(std::path::Path::new(&state.thread.cwd))
            .unwrap()
            .into_iter()
            .filter(|thread| thread.pinned)
            .map(|thread| thread.id)
            .collect::<Vec<_>>();
        assert_eq!(
            display,
            vec![
                threads[1].id.clone(),
                threads[2].id.clone(),
                threads[0].id.clone()
            ]
        );
        let Overlay::ThreadPicker {
            selected,
            threads: picker,
            action,
        } = &state.overlay
        else {
            panic!("expected the refreshed pin picker");
        };
        assert_eq!(*action, ThreadPickerAction::Pin);
        assert_eq!(*selected, 0);
        assert_eq!(picker[0].full_id, threads[1].id);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("moved second up")),
            "{:?}",
            state.notice
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin move {} down", &threads[1].id[..8]),
        );
        let display = store
            .lock()
            .unwrap()
            .list_threads_for_path_display(std::path::Path::new(&state.thread.cwd))
            .unwrap()
            .into_iter()
            .filter(|thread| thread.pinned)
            .map(|thread| thread.id)
            .collect::<Vec<_>>();
        assert_eq!(
            display,
            vec![
                threads[2].id.clone(),
                threads[1].id.clone(),
                threads[0].id.clone()
            ]
        );
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("moved second down")),
            "{:?}",
            state.notice
        );

        let foreign = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "foreign".to_string(),
                cwd: format!("{}-other", state.thread.cwd),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_pinned(&foreign.id, true)
            .unwrap();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin move {} up", &threads[2].id[..8]),
        );
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("already first")),
            "{:?}",
            state.notice
        );
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin move {} down", &threads[0].id[..8]),
        );
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("already last")),
            "{:?}",
            state.notice
        );

        let unpinned = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "unpinned".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin move {} down", &unpinned.id[..8]),
        );
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("pin unpinned before moving")),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn pin_move_choices_are_exposed() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "pinned".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_pinned(&thread.id, true)
            .unwrap();
        let unpinned = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "unpinned".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let foreign = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "foreign".to_string(),
                cwd: "/tmp/foreign-pin-choices".to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .set_thread_pinned(&foreign.id, true)
            .unwrap();
        state.input = "/pin move ".to_string();
        let mut moves = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .filter(|suggestion| suggestion.starts_with("/pin move "))
            .collect::<Vec<_>>();
        moves.sort();
        let prefix = &thread.id[..8];
        assert_eq!(
            moves,
            vec![
                format!("/pin move {prefix} down"),
                format!("/pin move {prefix} up")
            ]
        );
        let all = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert!(!all.iter().any(|choice| choice == "/pin move"));
        assert!(!all.iter().any(|choice| choice.contains(&unpinned.id[..8])));
        assert!(!all.iter().any(|choice| choice.contains(&foreign.id[..8])));
    }

    #[test]
    fn pin_picker_ctrl_arrows_reorder_without_closing() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut threads = Vec::new();
        for title in ["first", "second", "third"] {
            let thread = store
                .lock()
                .unwrap()
                .create_thread(NewThread {
                    title: title.to_string(),
                    cwd: state.thread.cwd.clone(),
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .lock()
                .unwrap()
                .set_thread_pinned(&thread.id, true)
                .unwrap();
            threads.push(thread);
        }
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/pin");
        let Overlay::ThreadPicker {
            threads: picker,
            action,
            ..
        } = &state.overlay
        else {
            panic!("expected the pin picker");
        };
        assert_eq!(*action, ThreadPickerAction::Pin);
        assert_eq!(
            picker
                .iter()
                .take(3)
                .map(|choice| choice.full_id.as_str())
                .collect::<Vec<_>>(),
            vec![
                threads[2].id.as_str(),
                threads[1].id.as_str(),
                threads[0].id.as_str()
            ]
        );
        state.overlay = Overlay::ThreadPicker {
            selected: 1,
            threads: picker.clone(),
            action: ThreadPickerAction::Pin,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            modified_key(KeyCode::Up, KeyModifiers::CONTROL),
        );
        let Overlay::ThreadPicker {
            selected,
            threads: picker,
            action,
        } = &state.overlay
        else {
            panic!("expected the pin picker after Ctrl+Up");
        };
        assert_eq!(*action, ThreadPickerAction::Pin);
        assert_eq!(*selected, 0);
        assert_eq!(picker[0].full_id, threads[1].id);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("moved second up")),
            "{:?}",
            state.notice
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            modified_key(KeyCode::Down, KeyModifiers::CONTROL),
        );
        let Overlay::ThreadPicker {
            selected,
            threads: picker,
            action,
        } = &state.overlay
        else {
            panic!("expected the pin picker after Ctrl+Down");
        };
        assert_eq!(*action, ThreadPickerAction::Pin);
        assert_eq!(*selected, 1);
        assert_eq!(picker[1].full_id, threads[1].id);
        let display = store
            .lock()
            .unwrap()
            .list_threads_for_path_display(std::path::Path::new(&state.thread.cwd))
            .unwrap()
            .into_iter()
            .filter(|thread| thread.pinned)
            .map(|thread| thread.id)
            .collect::<Vec<_>>();
        assert_eq!(
            display,
            vec![
                threads[2].id.clone(),
                threads[1].id.clone(),
                threads[0].id.clone()
            ]
        );
    }

    #[test]
    fn pin_picker_ctrl_arrows_report_boundaries_and_unpinned() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut threads = Vec::new();
        for title in ["first", "second"] {
            let thread = store
                .lock()
                .unwrap()
                .create_thread(NewThread {
                    title: title.to_string(),
                    cwd: state.thread.cwd.clone(),
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            store
                .lock()
                .unwrap()
                .set_thread_pinned(&thread.id, true)
                .unwrap();
            threads.push(thread);
        }
        let _unpinned = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "unpinned".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/pin");
        state.overlay = Overlay::ThreadPicker {
            selected: 0,
            threads: match &state.overlay {
                Overlay::ThreadPicker { threads, .. } => threads.clone(),
                _ => panic!("expected the pin picker"),
            },
            action: ThreadPickerAction::Pin,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            modified_key(KeyCode::Up, KeyModifiers::CONTROL),
        );
        let Overlay::ThreadPicker { selected, .. } = &state.overlay else {
            panic!("expected the pin picker at first");
        };
        assert_eq!(*selected, 0);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("already first")),
            "{:?}",
            state.notice
        );

        state.overlay = Overlay::ThreadPicker {
            selected: 2,
            threads: match &state.overlay {
                Overlay::ThreadPicker { threads, .. } => threads.clone(),
                _ => panic!("expected the pin picker"),
            },
            action: ThreadPickerAction::Pin,
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            modified_key(KeyCode::Down, KeyModifiers::CONTROL),
        );
        let Overlay::ThreadPicker { selected, .. } = &state.overlay else {
            panic!("expected the pin picker at unpinned");
        };
        assert_eq!(*selected, 2);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("pin unpinned before moving")),
            "{:?}",
            state.notice
        );

        state.notice = None;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            modified_key(KeyCode::Up, KeyModifiers::CONTROL | KeyModifiers::SHIFT),
        );
        assert!(matches!(state.overlay, Overlay::ThreadPicker { .. }));
        assert!(state.notice.is_none());
    }

    #[test]
    fn pin_prefix_rejects_foreign_and_ambiguous_matches() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let foreign = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "foreign".to_string(),
                cwd: "/tmp/foreign-pin".to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let first = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "first".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let second = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "second".to_string(),
                cwd: state.thread.cwd.clone(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let (engine_command_sender, _engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            &format!("/pin {}", foreign.id),
        );
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("no thread in this project")),
            "{:?}",
            state.notice
        );
        assert!(
            !store
                .lock()
                .unwrap()
                .get_thread(&foreign.id)
                .unwrap()
                .unwrap()
                .pinned
        );

        assert!(toggle_thread_pin_by_id(&mut state, &store, "").is_none());
        assert!(
            state.notice.as_deref().is_some_and(
                |notice| notice.contains("matches") && notice.contains("more characters")
            ),
            "{:?}",
            state.notice
        );
        assert!(
            !store
                .lock()
                .unwrap()
                .get_thread(&first.id)
                .unwrap()
                .unwrap()
                .pinned
        );
        assert!(
            !store
                .lock()
                .unwrap()
                .get_thread(&second.id)
                .unwrap()
                .unwrap()
                .pinned
        );
    }

    #[test]
    fn thread_picker_status_covers_every_phase() {
        assert_eq!(short_thread_status(None), "new");
        assert_eq!(short_thread_status(Some(TurnPhase::Queued)), "queued");
        assert_eq!(short_thread_status(Some(TurnPhase::Running)), "working");
        assert_eq!(short_thread_status(Some(TurnPhase::Settling)), "finishing");
        assert_eq!(short_thread_status(Some(TurnPhase::Completed)), "ready");
        assert_eq!(short_thread_status(Some(TurnPhase::Failed)), "failed");
        assert_eq!(short_thread_status(Some(TurnPhase::Interrupted)), "stopped");
        assert_eq!(short_thread_status(Some(TurnPhase::Unverified)), "check");
    }

    #[test]
    fn missing_provider_label_is_explicit() {
        assert_eq!(
            provider_label_with(ProviderId::Cursor, false),
            "cursor (not installed)"
        );
        assert_eq!(provider_label_with(ProviderId::Cursor, true), "cursor");
    }

    fn tool_message(id: i64, thread_id: &str, turn: i64, text: &str) -> MessageRow {
        MessageRow {
            id,
            thread_id: thread_id.to_string(),
            turn,
            role: "tool".into(),
            provider: Some("codex".into()),
            model: None,
            text: text.to_string(),
            created_at: String::new(),
        }
    }

    #[test]
    fn commands_overlay_lists_expands_and_scrolls() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        state.history = vec![
            tool_message(1, &thread_id, 1, "✓ shell cargo test"),
            tool_message(2, &thread_id, 2, "✓ shell cargo build"),
        ];
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/commands");
        match &state.overlay {
            Overlay::CommandList {
                selected,
                expanded,
                turn,
            } => {
                assert_eq!(*selected, 1, "the newest command is selected");
                assert!(!expanded);
                assert_eq!(*turn, None);
            }
            _ => panic!("expected the command list"),
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        match &state.overlay {
            Overlay::CommandList {
                selected, expanded, ..
            } => {
                assert_eq!(*selected, 0);
                assert!(expanded);
            }
            _ => panic!("expected the command list"),
        }
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("tool calls · all turns · 2"), "{text}");
        assert!(text.contains("turn 1"), "{text}");
        assert!(text.contains("cargo test"), "{text}");
    }

    #[test]
    fn review_copy_does_not_steal_note_text() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.review = Some(ReviewState {
            turn: 1,
            fingerprint: "fingerprint".into(),
            rows: vec![diff_render::DiffRowRef {
                path: "src/lib.rs".into(),
                line_number: 7,
                added: true,
                removed: false,
                text: "let value = 1;".into(),
            }],
            selected: 0,
            notes: Vec::new(),
            note_input: Some("ab".into()),
        });
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::empty()),
        );
        assert_eq!(
            state.review.as_ref().unwrap().note_input.as_deref(),
            Some("abc"),
            "c remains note text"
        );
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        );
        assert_eq!(
            state.review.as_ref().unwrap().note_input.as_deref(),
            Some("abc"),
            "ctrl+y copies without typing"
        );
        state.review.as_mut().unwrap().note_input = None;
        let command = std::env::var("BATON_CLIPBOARD_COMMAND").unwrap_or_default();
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::empty()),
        );
        let notice = state.notice.clone().unwrap_or_default();
        assert!(
            notice.contains("copied"),
            "expected a copy notice, got {notice:?} with clipboard command {command:?}"
        );
    }

    #[test]
    fn activity_opens_expands_and_returns_after_review() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        {
            let guard = store.lock().unwrap();
            guard
                .start_turn_record(&thread_id, 1, ProviderId::Codex, Some("model"))
                .unwrap();
            guard
                .finish_turn_record(&thread_id, 1, TurnPhase::Completed, None)
                .unwrap();
            guard
                .add_message(
                    &thread_id,
                    1,
                    "tool",
                    Some("codex"),
                    Some("model"),
                    "✓ shell cargo test",
                )
                .unwrap();
            guard
                .add_message(
                    &thread_id,
                    1,
                    "diff",
                    None,
                    None,
                    "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n",
                )
                .unwrap();
        }
        state.history = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &sender, "/activity");
        assert!(matches!(
            state.activity,
            Some(ActivityView {
                expanded: false,
                ..
            })
        ));
        assert_eq!(state.activity.as_ref().unwrap().rows.len(), 1);
        assert!(
            crate::activity::summary(&state.activity.as_ref().unwrap().rows[0])
                .contains("1 tool call")
        );
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        assert!(state.activity.as_ref().unwrap().expanded);
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::empty()),
        );
        assert!(state.review.is_some(), "d opens the turn diff");
        assert!(state.activity.is_some(), "activity stays behind review");
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
        );
        assert!(state.review.is_none());
        assert!(
            state.activity.is_some(),
            "closing review returns to activity"
        );
    }

    #[test]
    fn commands_can_be_filtered_to_one_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        state.history = vec![
            tool_message(1, &thread_id, 1, "✓ shell cargo test"),
            tool_message(2, &thread_id, 2, "✓ shell cargo build"),
        ];
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &sender, "/commands 1");
        match &state.overlay {
            Overlay::CommandList {
                selected,
                expanded,
                turn,
            } => {
                assert_eq!(*turn, Some(1));
                assert_eq!(*selected, 0);
                assert!(!expanded);
            }
            _ => panic!("expected the command list"),
        }
        handle_command(&mut state, &store, &sender, "/commands 99");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("no tool calls for turn 99"));
    }

    #[test]
    fn a_settled_turn_hints_at_activity() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        {
            let guard = store.lock().unwrap();
            guard
                .start_turn_record(&thread_id, 1, ProviderId::Codex, Some("model"))
                .unwrap();
            guard
                .finish_turn_record(&thread_id, 1, TurnPhase::Completed, None)
                .unwrap();
            guard
                .add_message(
                    &thread_id,
                    1,
                    "tool",
                    Some("codex"),
                    Some("model"),
                    "✓ shell cargo test",
                )
                .unwrap();
        }
        state.history = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_engine_event(
            &mut state,
            &store,
            EngineEvent::TurnFinished {
                thread_id,
                ok: true,
                error: None,
                phase: TurnPhase::Completed,
            },
            &sender,
        );
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("/activity to inspect"), "{notice}");
        assert!(notice.contains("1 tool calls"), "{notice}");
    }

    #[test]
    fn effort_picker_sets_and_shows_effort() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Codex;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/effort");
        assert!(matches!(state.overlay, Overlay::EffortPicker { .. }));
        for _ in 0..3 {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        assert_eq!(state.thread.reasoning_effort.as_deref(), Some("high"));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("effort high"), "{text}");
    }

    #[test]
    fn orchestrate_command_opens_a_picker_and_switches_mode() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.input = "/orchestrate".to_string();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(
            state.overlay,
            Overlay::OrchestratePicker { selected: 0 }
        ));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        for value in [
            "orchestrate · current:",
            "Orchestrate mode",
            "Single harness mode",
            "Plan-only goal",
            "Recent runs",
        ] {
            assert!(text.contains(value), "{value} missing: {text}");
        }

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.thread.session_mode, SessionMode::Single);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("single harness mode"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn goal_command_opens_a_picker_and_pauses_the_goal() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.goal = Some("ship the reviewer gate".to_string());
        state.goal_paused = false;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.input = "/goal".to_string();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::GoalPicker { selected: 0 }));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        for value in [
            "goal · current: ship the reviewer gate",
            "Set a new goal",
            "Pause goal",
            "Resume goal",
            "Clear goal",
        ] {
            assert!(text.contains(value), "{value} missing: {text}");
        }

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert!(state.goal_paused);
        assert_eq!(state.goal.as_deref(), Some("ship the reviewer gate"));
    }

    #[test]
    fn goal_picker_set_row_returns_to_the_composer() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.goal = None;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.overlay = Overlay::GoalPicker { selected: 0 };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.input, "/goal ");
    }

    #[test]
    fn auth_picker_scrolls_to_every_provider_and_shows_one_cursor() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::AuthPicker { selected: 0 };
        let first = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(first.contains("billing mode · 1/12"), "{first}");
        assert!(first.contains("claude subscription"), "{first}");
        assert!(first.contains("cursor api"), "{first}");
        assert!(
            first.contains("antigravity api"),
            "a tall terminal shows every choice: {first}"
        );
        assert!(first.contains("opencode api"), "{first}");
        let selected = first
            .lines()
            .filter(|line| {
                line.contains('❯') && (line.contains(" subscription") || line.contains(" api ·"))
            })
            .count();
        assert_eq!(selected, 1, "{first}");

        state.overlay = Overlay::AuthPicker { selected: 11 };
        let last = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(last.contains("billing mode · 12/12"), "{last}");
        assert!(last.contains("antigravity api"), "{last}");
        let selected = last
            .lines()
            .filter(|line| {
                line.contains('❯') && (line.contains(" subscription") || line.contains(" api ·"))
            })
            .count();
        assert_eq!(selected, 1, "{last}");
    }

    #[test]
    fn auth_picker_scrolls_within_a_short_terminal() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::AuthPicker { selected: 11 };
        let text = buffer_lines(&render_state(&state, 120, 16)).join("\n");
        assert!(text.contains("billing mode · 12/12"), "{text}");
        assert!(text.contains("antigravity api"), "{text}");
        assert!(!text.contains("claude subscription"), "{text}");
        let selected = text
            .lines()
            .filter(|line| {
                line.contains('❯') && (line.contains(" subscription") || line.contains(" api ·"))
            })
            .count();
        assert_eq!(selected, 1, "{text}");
    }

    #[test]
    fn auth_query_opens_a_scoped_picker_for_that_harness() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.json");
        std::fs::write(&path, r#"{"codex":{"mode":"subscription"}}"#).unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.input = "/auth codex".to_string();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(
            state.input.is_empty(),
            "Enter must run the query, not complete it: {}",
            state.input
        );
        assert!(matches!(
            state.overlay,
            Overlay::AuthProviderPicker {
                provider: ProviderId::Codex,
                selected: 0
            }
        ));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("codex billing"), "{text}");
        assert!(text.contains("subscription"), "{text}");
        assert!(text.contains("api"), "{text}");
        assert!(text.contains("● subscription"), "{text}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"codex":{"mode":"subscription"}}"#,
            "opening the scoped picker must not rewrite config.json"
        );
    }

    #[test]
    fn auth_scoped_picker_applies_the_other_mode() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("BATON_TEST_CODEX_KEY", "probe-key");
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"apiKeyEnv":"BATON_TEST_CODEX_KEY"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::AuthProviderPicker {
            provider: ProviderId::Codex,
            selected: 0,
        };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        std::env::remove_var("BATON_TEST_CODEX_KEY");
        assert!(matches!(state.overlay, Overlay::None));
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("codex billing set to api"), "{notice}");
        let file = crate::config::load_config_file(home.path()).unwrap();
        assert_eq!(
            file.providers["codex"].mode,
            Some(crate::config::AuthMode::Api)
        );
    }

    #[test]
    fn switch_query_runs_instead_of_completing_to_a_model() {
        ensure_fake_harnesses();
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.input = "/switch codex".to_string();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(
            state.input.is_empty(),
            "Enter must run the switch, not complete it to a model: {}",
            state.input
        );
        assert_eq!(state.thread.current_provider, ProviderId::Codex);
        assert_eq!(state.thread.current_model, None);
    }

    #[test]
    fn auth_picker_applies_a_keyed_api_mode_and_closes() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("BATON_TEST_GROK_KEY", "probe-key");
        std::fs::write(
            home.path().join("config.json"),
            r#"{"grok":{"apiKeyEnv":"BATON_TEST_GROK_KEY"}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::AuthPicker { selected: 7 };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        std::env::remove_var("BATON_TEST_GROK_KEY");
        assert!(matches!(state.overlay, Overlay::None));
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("grok billing set to api"), "{notice}");
        let file = crate::config::load_config_file(home.path()).unwrap();
        assert_eq!(
            file.providers["grok"].mode,
            Some(crate::config::AuthMode::Api)
        );
    }

    #[test]
    fn auth_picker_keeps_open_and_names_a_missing_key() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"grok":{"mode":"subscription","apiKeyEnv":"BATON_TEST_MISSING_GROK_KEY"}}"#,
        )
        .unwrap();
        std::env::remove_var("BATON_TEST_MISSING_GROK_KEY");
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::AuthPicker { selected: 7 };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        assert!(matches!(state.overlay, Overlay::AuthPicker { selected: 7 }));
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("no API key for grok"), "{notice}");
        assert!(notice.contains("BATON_TEST_MISSING_GROK_KEY"), "{notice}");
    }

    #[test]
    fn auth_picker_refuses_to_overwrite_a_malformed_config() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.json");
        std::fs::write(&path, "{broken").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::AuthPicker { selected: 0 };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        );
        assert!(matches!(state.overlay, Overlay::AuthPicker { selected: 0 }));
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("cannot read config"), "{notice}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
    }

    #[test]
    fn memory_command_opens_harness_memory_files_and_auto_memory() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut env = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        env.project_dir_name = Some("test-project".to_string());
        std::fs::create_dir_all(env.config_dir.join("rules")).unwrap();
        std::fs::write(env.config_dir.join("CLAUDE.md"), "user").unwrap();
        std::fs::write(env.config_dir.join("rules").join("one.md"), "rule").unwrap();
        std::fs::create_dir_all(env.codex_home.clone()).unwrap();
        std::fs::write(env.codex_home.join("AGENTS.md"), "codex").unwrap();
        std::fs::write(home.path().join("CLAUDE.md"), "project").unwrap();
        std::fs::write(home.path().join("AGENTS.md"), "agents").unwrap();
        let memory = env
            .config_dir
            .join("projects")
            .join("test-project")
            .join("memory");
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::write(memory.join("MEMORY.md"), "index").unwrap();
        std::fs::write(memory.join("topic.md"), "topic").unwrap();
        state.memory_environment = env;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        let Overlay::MemoryPicker { listing, .. } = &state.overlay else {
            panic!("expected memory picker");
        };
        let labels = listing
            .rows()
            .into_iter()
            .map(|(_, row)| row.label.as_str())
            .collect::<Vec<_>>();
        assert!(labels.contains(&"User instructions"));
        assert!(labels.contains(&"Project instructions"));
        assert!(labels.contains(&"Auto-memory"));
        assert!(labels.contains(&"Auto-memory index"));
        assert!(labels.iter().any(|label| label.ends_with("topic.md")));
        assert!(labels.contains(&"Open auto-memory folder"));
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("Memory ·"), "{text}");
        assert!(text.contains("←→ toggle"), "{text}");
        assert!(text.contains("enter open"), "{text}");
        assert!(
            text.contains("Auto-memory  user unset · effective on · default"),
            "{text}"
        );
        let last = match &state.overlay {
            Overlay::MemoryPicker { listing, .. } => listing.row_count().saturating_sub(1),
            _ => 0,
        };
        if let Overlay::MemoryPicker { selected, .. } = &mut state.overlay {
            *selected = last;
        }
        let short = buffer_lines(&render_state(&state, 120, 15)).join("\n");
        assert!(short.contains("Open auto-memory folder"), "{short}");
    }

    #[test]
    fn memory_picker_toggles_auto_memory_and_persists_the_user_setting() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.memory_environment = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        let toggle_index = match &state.overlay {
            Overlay::MemoryPicker { listing, .. } => listing
                .rows()
                .iter()
                .position(|(_, row)| {
                    row.action == crate::memory_files::MemoryAction::ToggleAutoMemory
                })
                .expect("auto-memory toggle"),
            _ => panic!("expected memory picker"),
        };
        if let Overlay::MemoryPicker { selected, .. } = &mut state.overlay {
            *selected = toggle_index;
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let settings = home.path().join("claude").join("settings.json");
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(value["autoMemoryEnabled"], false);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("auto-memory user setting off"));
        let Overlay::MemoryPicker { listing, .. } = &state.overlay else {
            panic!("toggle keeps the picker open");
        };
        assert!(!listing.auto_memory.enabled);

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(value["autoMemoryEnabled"], true);
    }

    #[test]
    fn memory_picker_toggle_shows_when_a_project_setting_masks_the_user_value() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        std::fs::write(
            home.path().join(".claude").join("settings.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        state.memory_environment = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        let toggle_index = match &state.overlay {
            Overlay::MemoryPicker { listing, .. } => listing
                .rows()
                .iter()
                .position(|(_, row)| {
                    row.action == crate::memory_files::MemoryAction::ToggleAutoMemory
                })
                .expect("auto-memory toggle"),
            _ => panic!("expected memory picker"),
        };
        if let Overlay::MemoryPicker { selected, .. } = &mut state.overlay {
            *selected = toggle_index;
        }

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let Overlay::MemoryPicker { listing, .. } = &state.overlay else {
            panic!("toggle keeps the picker open");
        };
        let detail = &listing.rows()[toggle_index].1.detail;
        assert!(detail.contains("user off"), "{detail}");
        assert!(detail.contains("effective off"), "{detail}");
        assert!(detail.contains("project settings"), "{detail}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("auto-memory user setting on"), "{notice}");
        assert!(
            notice.contains("effective off from project settings"),
            "{notice}"
        );
    }

    #[test]
    fn memory_picker_creates_a_missing_file_and_prepares_the_editor() {
        let _editor_env = tests::EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let visual = std::env::var_os("VISUAL");
        let editor = std::env::var_os("EDITOR");
        std::env::set_var("VISUAL", "true");
        std::env::remove_var("EDITOR");

        state.memory_environment = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let path = home.path().join("claude").join("CLAUDE.md");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# CLAUDE.md\n\n");
        let open = state.pending_editor_open.as_ref().expect("editor launch");
        assert_eq!(open.command.program, "true");
        assert!(open.label.ends_with("claude/CLAUDE.md"));
        assert!(matches!(state.overlay, Overlay::None));

        match visual {
            Some(value) => std::env::set_var("VISUAL", value),
            None => std::env::remove_var("VISUAL"),
        }
        match editor {
            Some(value) => std::env::set_var("EDITOR", value),
            None => std::env::remove_var("EDITOR"),
        }
    }

    #[test]
    fn memory_picker_missing_editor_does_not_create_the_file() {
        let _editor_env = tests::EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let visual = std::env::var_os("VISUAL");
        let editor = std::env::var_os("EDITOR");
        std::env::set_var("VISUAL", home.path().join("missing-editor"));
        std::env::remove_var("EDITOR");

        state.memory_environment = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let path = home.path().join("claude").join("CLAUDE.md");
        assert!(!path.exists(), "a missing editor must not create the file");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("not on PATH"));
        assert!(matches!(state.overlay, Overlay::MemoryPicker { .. }));

        match visual {
            Some(value) => std::env::set_var("VISUAL", value),
            None => std::env::remove_var("VISUAL"),
        }
        match editor {
            Some(value) => std::env::set_var("EDITOR", value),
            None => std::env::remove_var("EDITOR"),
        }
    }

    #[test]
    fn memory_picker_scrolls_to_the_selected_row_past_ten_entries() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let env = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        std::fs::create_dir_all(env.config_dir.join("rules")).unwrap();
        for index in 0..12 {
            std::fs::write(
                env.config_dir
                    .join("rules")
                    .join(format!("rule-{index:02}.md")),
                "rule",
            )
            .unwrap();
        }
        state.memory_environment = env;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        let selected = match &state.overlay {
            Overlay::MemoryPicker { listing, .. } => listing
                .rows()
                .iter()
                .position(|(_, row)| row.label.ends_with("rule-11.md"))
                .expect("last rule"),
            _ => panic!("expected memory picker"),
        };
        if let Overlay::MemoryPicker {
            selected: current, ..
        } = &mut state.overlay
        {
            *current = selected;
        }
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("rule-11.md"), "{text}");
        assert!(text.contains("Memory · 13/"), "{text}");
    }

    #[test]
    fn memory_picker_opens_the_auto_memory_folder() {
        let _editor_env = tests::EDITOR_ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let visual = std::env::var_os("VISUAL");
        let editor = std::env::var_os("EDITOR");
        std::env::set_var("VISUAL", "true");
        std::env::remove_var("EDITOR");
        state.memory_environment = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        let (folder_index, memory) = match &state.overlay {
            Overlay::MemoryPicker { listing, .. } => (
                listing
                    .rows()
                    .iter()
                    .position(|(_, row)| {
                        matches!(
                            row.action,
                            crate::memory_files::MemoryAction::OpenFolder { .. }
                        )
                    })
                    .expect("auto-memory folder"),
                listing.auto_memory.directory.clone(),
            ),
            _ => panic!("expected memory picker"),
        };
        if let Overlay::MemoryPicker { selected, .. } = &mut state.overlay {
            *selected = folder_index;
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(memory.is_dir(), "auto-memory folder was created");
        let open = state.pending_editor_open.as_ref().expect("editor launch");
        assert!(open.label.ends_with("memory"));
        assert!(matches!(state.overlay, Overlay::None));

        match visual {
            Some(value) => std::env::set_var("VISUAL", value),
            None => std::env::remove_var("VISUAL"),
        }
        match editor {
            Some(value) => std::env::set_var("EDITOR", value),
            None => std::env::remove_var("EDITOR"),
        }
    }

    #[test]
    fn auto_memory_toggle_is_read_only_when_the_environment_disables_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut env = crate::memory_files::MemoryEnvironment::for_test(
            home.path().join("claude"),
            home.path().join("codex"),
            home.path().to_path_buf(),
        );
        env.disable_auto_memory = Some(true);
        state.memory_environment = env;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/memory");
        let toggle_index = match &state.overlay {
            Overlay::MemoryPicker { listing, .. } => listing
                .rows()
                .iter()
                .position(|(_, row)| {
                    row.action == crate::memory_files::MemoryAction::ToggleAutoMemory
                })
                .expect("auto-memory toggle"),
            _ => panic!("expected memory picker"),
        };
        if let Overlay::MemoryPicker { selected, .. } = &mut state.overlay {
            *selected = toggle_index;
        }
        let text = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(text.contains("auto-memory read-only"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("auto-memory is read-only"));
        assert!(!home.path().join("claude").join("settings.json").exists());
        assert!(matches!(state.overlay, Overlay::MemoryPicker { .. }));
    }

    fn git_repo(root: &std::path::Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        let hooks = std::env::temp_dir().join("baton-test-no-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        run(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
        run(&["config", "commit.gpgsign", "false"]);
        run(&["config", "push.autoSetupRemote", "false"]);
        run(&["config", "status.showUntrackedFiles", "all"]);
        let excludes = std::env::temp_dir().join("baton-test-empty-excludes");
        std::fs::write(&excludes, "").unwrap();
        run(&["config", "core.excludesFile", excludes.to_str().unwrap()]);
        run(&["config", "user.email", "test@test"]);
        run(&["config", "user.name", "test"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
    }

    fn git_commit_count(root: &std::path::Path) -> usize {
        let output = std::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(root)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap()
    }

    fn git_bare_remote() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "--bare", "-q", "-b", "main"])
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(status.success());
        root
    }

    fn git_add_remote(repo: &std::path::Path, name: &str, remote: &std::path::Path) {
        let status = std::process::Command::new("git")
            .args(["remote", "add", name, remote.to_str().unwrap()])
            .current_dir(repo)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn git_command_flow() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git");
        let Overlay::GitPicker {
            selected, status, ..
        } = &state.overlay
        else {
            panic!("expected git picker");
        };
        assert_eq!(*selected, 0);
        assert_eq!(status.changed_files(), vec!["dirty.txt".to_string()]);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Git ·"), "{text}");
        assert!(text.contains("Commit all changes"), "{text}");
        assert!(text.contains("Commit staged changes"), "{text}");
        assert!(text.contains("Push current branch"), "{text}");
        assert!(text.contains("nothing staged"), "{text}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("nothing staged"));
        assert!(matches!(state.overlay, Overlay::GitPicker { .. }));

        let before = git_commit_count(repo.path());
        handle_command(&mut state, &store, &engine_command_sender, "/git commit");
        let Overlay::GitConfirm { plan, .. } = &state.overlay else {
            panic!("expected git confirm");
        };
        assert_eq!(plan.mode, crate::git_workflow::CommitMode::All);
        assert_eq!(plan.files, vec!["dirty.txt".to_string()]);
        assert!(plan.message.starts_with("baton: update"));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Commit ·"), "{text}");
        assert!(text.contains("message: baton: update"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert_eq!(git_commit_count(repo.path()), before);
        assert!(!crate::git_workflow::inspect(repo.path())
            .unwrap()
            .is_clean());
        assert!(matches!(state.overlay, Overlay::GitPicker { .. }));

        handle_command(&mut state, &store, &engine_command_sender, "/git commit");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(git_commit_count(repo.path()), before + 1);
        assert!(state.notice.as_deref().unwrap_or("").contains("committed"));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(crate::git_workflow::inspect(repo.path())
            .unwrap()
            .is_clean());

        std::fs::write(repo.path().join("base.txt"), "staged\n").unwrap();
        let status = std::process::Command::new("git")
            .args(["add", "base.txt"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(repo.path().join("other.txt"), "other\n").unwrap();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/git commit --staged",
        );
        let Overlay::GitConfirm { plan, .. } = &state.overlay else {
            panic!("expected git confirm for staged changes");
        };
        assert_eq!(plan.mode, crate::git_workflow::CommitMode::Staged);
        assert_eq!(plan.files, vec!["base.txt".to_string()]);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/git commit fix --staged parsing",
        );
        let Overlay::GitConfirm { plan, .. } = &state.overlay else {
            panic!("expected git confirm for a free-form message");
        };
        assert_eq!(plan.mode, crate::git_workflow::CommitMode::All);
        assert_eq!(plan.message, "fix --staged parsing");
    }

    #[test]
    fn git_command_outside_a_repository_shows_a_notice() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/git");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("not inside a git repository"));
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn git_commit_is_blocked_by_open_work_in_the_worktree() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let sibling = repo.path().join("sibling");
        std::fs::create_dir_all(&sibling).unwrap();
        let other = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "sibling".to_string(),
                cwd: sibling.to_string_lossy().to_string(),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .lock()
            .unwrap()
            .start_turn_record(&other.id, 1, ProviderId::Claude, None)
            .unwrap();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git commit");
        assert!(state.notice.as_deref().unwrap_or("").contains("open"));
        assert!(matches!(state.overlay, Overlay::None));

        handle_command(&mut state, &store, &engine_command_sender, "/git");
        let Overlay::GitPicker { blocked, .. } = &state.overlay else {
            panic!("expected git picker");
        };
        assert!(blocked.as_deref().unwrap_or("").contains("open"));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("commit blocked"), "{text}");

        store
            .lock()
            .unwrap()
            .finish_turn_record(&other.id, 1, TurnPhase::Completed, None)
            .unwrap();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::GitConfirm { .. }));
    }

    #[test]
    fn git_status_uses_the_repository_root_and_closes_with_escape() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let subdirectory = repo.path().join("sub");
        std::fs::create_dir_all(&subdirectory).unwrap();
        std::fs::write(repo.path().join("root.txt"), "root\n").unwrap();
        std::fs::write(subdirectory.join("file.txt"), "sub\n").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        state.thread.cwd = subdirectory.to_string_lossy().to_string();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git");
        assert!(matches!(state.overlay, Overlay::GitPicker { .. }));
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));

        handle_command(&mut state, &store, &engine_command_sender, "/git status");
        let Overlay::GitStatus { status, scroll } = &state.overlay else {
            panic!("expected git status");
        };
        assert_eq!(*scroll, 0);
        let rows = status.display_changes();
        assert!(rows.iter().any(|row| row.ends_with("root.txt")), "{rows:?}");
        assert!(
            rows.iter().any(|row| row.ends_with("sub/file.txt")),
            "{rows:?}"
        );
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Git status"), "{text}");
        assert!(text.contains("main"), "{text}");
        assert!(text.contains("no upstream"), "{text}");
        assert!(text.contains("root.txt"), "{text}");
        assert!(text.contains("sub/file.txt"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));

        std::fs::write(repo.path().join(".git").join("MERGE_HEAD"), "deadbeef\n").unwrap();
        handle_command(&mut state, &store, &engine_command_sender, "/git status");
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("a merge in progress"), "{text}");
        std::fs::remove_file(repo.path().join(".git").join("MERGE_HEAD")).unwrap();
    }

    #[test]
    fn git_confirmation_scrolls_past_the_visible_window() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        for index in 0..24 {
            std::fs::write(
                repo.path().join(format!("file-{index:02}.txt")),
                format!("{index}\n"),
            )
            .unwrap();
        }
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git commit");
        let Overlay::GitConfirm { plan, scroll } = &state.overlay else {
            panic!("expected git confirm");
        };
        assert_eq!(plan.files.len(), 24);
        assert_eq!(*scroll, 0);
        let text = buffer_lines(&render_state(&state, 120, 20)).join("\n");
        assert!(text.contains("more below"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::End),
        );
        let text = buffer_lines(&render_state(&state, 120, 20)).join("\n");
        assert!(text.contains("file-23.txt"), "{text}");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::GitPicker { .. }));

        handle_command(&mut state, &store, &engine_command_sender, "/git status");
        let Overlay::GitStatus { status, .. } = &mut state.overlay else {
            panic!("expected git status");
        };
        status.operation = Some("a merge".to_string());
        status.conflicts = true;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::End),
        );
        let text = buffer_lines(&render_state(&state, 120, 20)).join("\n");
        assert!(text.contains("file-23.txt"), "{text}");
        assert!(text.contains("a merge in progress"), "{text}");
        assert!(text.contains("unresolved conflicts"), "{text}");
    }

    #[test]
    fn git_merge_picker_and_confirmation() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
        let gh = repo.path().join("fake-gh-merge");
        std::fs::write(
            &gh,
            format!(
                r#"#!/bin/sh
set -eu
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"number":42,"title":"Add merge","url":"https://github.com/example/repo/pull/42","state":"OPEN","headRefName":"main","headRefOid":"{head}","isDraft":false,"mergeable":"MERGEABLE"}}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "merge" ]; then
  printf '%s\n' "$@" >> merge-args.txt
  exit 0
fi
exit 1
"#
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("BATON_GH_BIN", &gh);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &sender, "/git merge");
        assert!(matches!(
            state.overlay,
            Overlay::GitMergePicker { selected: 0 }
        ));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        for value in [
            "Merge pull request",
            "Squash and merge",
            "Create a merge commit",
            "Rebase and merge",
        ] {
            assert!(text.contains(value), "{value} missing: {text}");
        }
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        let Overlay::GitMergeConfirm { plan } = &state.overlay else {
            panic!("expected merge confirmation");
        };
        assert_eq!(plan.method, crate::git_workflow::PrMergeMethod::Squash);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(
            text.contains("Merge pull request #42 · Squash and merge"),
            "{text}"
        );
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("merged pull request #42 (squash method)"),
            "{:?}",
            state.notice
        );
        let args = std::fs::read_to_string(repo.path().join("merge-args.txt")).unwrap();
        assert!(args.contains("merge\n42\n--squash"), "{args}");

        handle_command(&mut state, &store, &sender, "/git merge");
        handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        let Overlay::GitMergeConfirm { plan } = &state.overlay else {
            panic!("expected rebase confirmation");
        };
        assert_eq!(plan.method, crate::git_workflow::PrMergeMethod::Rebase);
        handle_key(&mut state, &store, &sender, key(KeyCode::Esc));
        assert!(matches!(state.overlay, Overlay::GitPicker { .. }));

        // `/git` row order: Open pull request 5, Review 6, Merge 7.
        handle_command(&mut state, &store, &sender, "/git");
        for _ in 0..6 {
            handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        }
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::GitReviewPicker { .. }));
        handle_command(&mut state, &store, &sender, "/git");
        for _ in 0..7 {
            handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        }
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::GitMergePicker { .. }));
        std::env::remove_var("BATON_GH_BIN");
    }

    #[test]
    fn git_review_picker_and_approve_confirmation() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
        let gh = repo.path().join("fake-gh-review");
        std::fs::write(
            &gh,
            format!(
                r#"#!/bin/sh
set -eu
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{{"number":42,"title":"Add review","url":"https://github.com/example/repo/pull/42","state":"OPEN","headRefName":"main","headRefOid":"{head}","isDraft":false}}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "review" ]; then
  printf '%s\n' "$@" >> review-args.txt
  exit 0
fi
exit 1
"#
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("BATON_GH_BIN", &gh);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &sender, "/git review");
        assert!(matches!(
            state.overlay,
            Overlay::GitReviewPicker { selected: 0 }
        ));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        for value in [
            "Review pull request",
            "Approve",
            "Request changes",
            "Comment",
        ] {
            assert!(text.contains(value), "{value} missing: {text}");
        }
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        let Overlay::GitReviewConfirm { plan, .. } = &state.overlay else {
            panic!("expected review confirmation");
        };
        assert_eq!(plan.number, 42);
        assert_eq!(plan.action, crate::git_workflow::PrReviewAction::Approve);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Review pull request #42 · Approve"), "{text}");
        assert!(text.contains("head:"), "{text}");
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("approved pull request #42"),
            "{:?}",
            state.notice
        );
        let args = std::fs::read_to_string(repo.path().join("review-args.txt")).unwrap();
        assert!(args.contains("review\n42\n--approve"), "{args}");

        handle_command(&mut state, &store, &sender, "/git review");
        handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.input, "/git review request-changes ");

        handle_command(
            &mut state,
            &store,
            &sender,
            "/git review comment please explain",
        );
        let Overlay::GitReviewConfirm { plan, .. } = &state.overlay else {
            panic!("expected review confirmation");
        };
        assert_eq!(plan.body.as_deref(), Some("please explain"));
        handle_key(&mut state, &store, &sender, key(KeyCode::Esc));
        assert!(matches!(state.overlay, Overlay::GitPicker { .. }));

        handle_command(&mut state, &store, &sender, "/git review comment");
        assert!(!matches!(state.overlay, Overlay::GitReviewConfirm { .. }));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("needs a body"),
            "{:?}",
            state.notice
        );
        std::env::remove_var("BATON_GH_BIN");
    }

    #[test]
    fn git_checks_picker_shows_the_current_pr_and_checks() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let gh = repo.path().join("fake-gh");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
set -eu
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  cat <<'JSON'
{"number":42,"title":"Add checks","url":"https://github.com/example/repo/pull/42","state":"OPEN","mergeable":"MERGEABLE","headRefName":"feat/checks","isDraft":false}
JSON
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "checks" ]; then
  cat <<'JSON'
[{"name":"Test","state":"SUCCESS","bucket":"pass","description":"","link":"https://example/check"},{"name":"Lint","state":"PENDING","bucket":"pending","description":"waiting","link":""}]
JSON
  exit 0
fi
exit 1
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("BATON_GH_BIN", &gh);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/git");
        for _ in 0..4 {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                key(KeyCode::Down),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let Overlay::GitChecks { report, .. } = &state.overlay else {
            panic!("expected git checks overlay");
        };
        assert_eq!(report.pr.number, 42);
        assert_eq!(report.checks.len(), 2);
        let text = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(text.contains("Git checks · #42"), "{text}");
        assert!(text.contains("✓ Test · SUCCESS"), "{text}");
        assert!(text.contains("· Lint · PENDING · waiting"), "{text}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));

        handle_command(&mut state, &store, &engine_command_sender, "/git checks");
        assert!(matches!(state.overlay, Overlay::GitChecks { .. }));
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        std::env::remove_var("BATON_GH_BIN");
    }

    #[test]
    fn git_pr_confirm_creates_the_planned_pull_request() {
        let _guard = EDITOR_ENV_LOCK.lock().unwrap();
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let run_git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        let base = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let base = String::from_utf8_lossy(&base.stdout).trim().to_string();
        let origin = repo.path().to_string_lossy().to_string();
        run_git(&["remote", "add", "origin", &origin]);
        run_git(&["update-ref", "refs/remotes/origin/main", &base]);
        run_git(&["checkout", "-q", "-b", "feat/pr"]);
        std::fs::write(repo.path().join("feature.txt"), "feature\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-q", "-m", "Add feature"]);
        let head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
        run_git(&["update-ref", "refs/remotes/origin/feat/pr", &head]);

        let gh = repo.path().join("fake-gh-pr");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
set -eu
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"defaultBranchRef":{"name":"main"},"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf 'no pull requests found for branch\n' >&2
  exit 1
fi
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  printf 'https://github.com/example/repo/pull/42\n'
  exit 0
fi
exit 1
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("BATON_GH_BIN", &gh);
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/git");
        for _ in 0..5 {
            handle_key(
                &mut state,
                &store,
                &engine_command_sender,
                key(KeyCode::Down),
            );
        }
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let Overlay::GitPrConfirm { plan, .. } = &state.overlay else {
            panic!("expected pull request confirmation");
        };
        assert_eq!(plan.title, "Add feature");
        assert!(plan.body.contains("## Summary"));
        assert!(plan.body.contains("- Add feature"));
        let text = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(
            text.contains("Pull request · example/repo · feat/pr → origin/main"),
            "{text}"
        );
        assert!(text.contains("title: Add feature"), "{text}");
        assert!(text.contains("- Add feature"), "{text}");

        let Overlay::GitPrConfirm { plan, .. } = &mut state.overlay else {
            unreachable!("the confirmation was checked above");
        };
        plan.title = format!("{}TITLE_END", "long title ".repeat(8));
        plan.body = (0..20)
            .map(|index| format!("body-{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let _ = render_state(&state, 80, 24);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::End),
        );
        let short = buffer_lines(&render_state(&state, 80, 24)).join("\n");
        assert!(short.contains("TITLE_END"), "{short}");
        assert!(short.contains("body-19"), "{short}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        std::env::remove_var("BATON_GH_BIN");
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("opened pull request #42"), "{notice}");
        assert!(
            notice.contains("https://github.com/example/repo/pull/42"),
            "{notice}"
        );
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn git_push_picker_and_push_to_a_local_remote() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let remote = git_bare_remote();
        git_add_remote(repo.path(), "origin", remote.path());
        std::fs::write(repo.path().join("pushed.txt"), "pushed\n").unwrap();
        let add = std::process::Command::new("git")
            .args(["add", "."])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(add.success());
        let commit = std::process::Command::new("git")
            .args(["commit", "-q", "-m", "pushed"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(commit.success());
        let base = std::process::Command::new("git")
            .args(["rev-parse", "HEAD~1"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let tracking = std::process::Command::new("git")
            .args([
                "update-ref",
                "refs/remotes/origin/main",
                String::from_utf8_lossy(&base.stdout).trim(),
            ])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(tracking.success());
        let upstream = std::process::Command::new("git")
            .args(["branch", "--set-upstream-to=origin/main", "main"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(upstream.success());
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git push");
        let Overlay::GitPushPicker { selected, targets } = &state.overlay else {
            panic!("expected push picker");
        };
        assert_eq!(*selected, 0);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].remote, "origin");
        assert_eq!(targets[0].remote_branch, "main");
        assert!(targets[0].upstream);
        assert_eq!(targets[0].ahead, 1);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Git push"), "{text}");
        assert!(text.contains("origin/main"), "{text}");
        assert!(text.contains("ahead 1"), "{text}");
        assert!(text.contains("Cancel"), "{text}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Push ·"), "{text}");
        assert!(text.contains("branch main -> origin/main"), "{text}");
        assert!(text.contains("never force"), "{text}");
        assert!(text.contains("ahead 1"), "{text}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("pushed main to origin/main"));
        assert!(!state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("upstream unchanged"));
        assert!(matches!(state.overlay, Overlay::None));
        let local = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        let remote_head = std::process::Command::new("git")
            .args(["rev-parse", "refs/heads/main"])
            .current_dir(remote.path())
            .output()
            .unwrap();
        assert_eq!(local.stdout, remote_head.stdout);
    }

    #[test]
    fn git_push_escape_and_no_remote_are_explicit() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git push");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("no git remote"));
        assert!(matches!(state.overlay, Overlay::None));

        let remote = git_bare_remote();
        git_add_remote(repo.path(), "origin", remote.path());
        handle_command(&mut state, &store, &engine_command_sender, "/git push");
        assert!(matches!(state.overlay, Overlay::GitPushPicker { .. }));
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::GitPushConfirm { .. }));
        state.orchestration_pending = true;
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));
        state.orchestration_pending = false;
    }

    #[test]
    fn git_picker_commit_all_confirms_and_commits() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let before = git_commit_count(repo.path());

        handle_command(&mut state, &store, &engine_command_sender, "/git");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(matches!(state.overlay, Overlay::GitConfirm { .. }));
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(git_commit_count(repo.path()), before + 1);
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn git_commands_block_while_orchestration_starts() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        state.orchestration_pending = true;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/git commit");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("orchestration is starting"));
        assert!(matches!(state.overlay, Overlay::None));

        handle_command(&mut state, &store, &engine_command_sender, "/git push");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("orchestration is starting"));
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn git_completion_lists_status_and_commit_actions() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "/git ".to_string();
        let suggestions = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert!(
            suggestions.contains(&"/git status".to_string()),
            "{suggestions:?}"
        );
        assert!(
            suggestions.contains(&"/git commit".to_string()),
            "{suggestions:?}"
        );
        assert!(
            suggestions.contains(&"/git commit --staged".to_string()),
            "{suggestions:?}"
        );
        assert!(
            suggestions.contains(&"/git push".to_string()),
            "{suggestions:?}"
        );
        assert!(
            suggestions.contains(&"/git checks".to_string()),
            "{suggestions:?}"
        );
        assert!(
            suggestions.contains(&"/git pr".to_string()),
            "{suggestions:?}"
        );
    }

    #[test]
    fn git_exact_commit_completion_runs_all_mode() {
        let repo = tempfile::tempdir().unwrap();
        git_repo(repo.path());
        std::fs::write(repo.path().join("dirty.txt"), "dirty\n").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.input = "/git commit".to_string();

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(state.input.is_empty());
        let Overlay::GitConfirm { plan, .. } = &state.overlay else {
            panic!("exact /git commit should open the confirmation");
        };
        assert_eq!(plan.mode, crate::git_workflow::CommitMode::All);
    }

    #[test]
    fn help_shows_common_paths_before_the_full_list() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        state.input = "/".to_string();
        let commands = suggestions_for(&state)
            .into_iter()
            .map(|suggestion| suggestion.insert)
            .collect::<Vec<_>>();
        assert!(commands.contains(&"/help".to_string()), "{commands:?}");
        assert!(commands.contains(&"/exit".to_string()), "{commands:?}");

        handle_command(&mut state, &store, &engine_command_sender, "/help");
        let text = state.notice.as_deref().unwrap_or("");
        assert!(text.starts_with("Type what you want to do."), "{text}");
        assert!(text.contains("Common"));
        assert!(text.contains("/orchestrate"));
        assert!(text.contains("/help all"));
        assert!(!text.contains("/compact"), "the default help stays short");

        handle_command(&mut state, &store, &engine_command_sender, "/help all");
        assert!(
            matches!(state.overlay, Overlay::Help { scroll: 0 }),
            "the full help is a scrollable overlay, not a notice"
        );
        assert!(state.notice.is_none());
        let text = help_all_text();
        for (name, _) in SLASH_COMMANDS {
            assert!(text.contains(name), "missing {name} from /help all");
        }
        assert!(text.contains("paste a multi-line prompt"), "{text}");
        assert!(text.contains("typing during a turn steers it"), "{text}");
        assert!(
            text.contains("enter on an empty composer sends the next queued message"),
            "{text}"
        );
    }

    #[test]
    fn help_all_scrolls_to_the_last_line_and_closes() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/help all");
        let first = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(first.contains("help ·"), "{first}");
        assert!(first.contains("/help"), "{first}");
        assert!(
            !first.contains("/exit"),
            "the first page does not reach the last command: {first}"
        );

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::End),
        );
        let last = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(last.contains("/exit"), "{last}");
        assert!(last.contains("shift+enter or alt+enter"), "{last}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));
    }

    fn task_repo() -> (tempfile::TempDir, std::path::PathBuf) {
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
        let origin = repo.path().to_string_lossy().to_string();
        git(&["remote", "add", "origin", &origin]);
        let gh = repo.path().join("fake-gh-task");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
set -eu
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":12,"title":"Fix the parser","url":"https://github.com/example/repo/issues/12","body":"The parser drops tokens.","state":"OPEN","labels":[{"name":"bug"}]}'
  exit 0
fi
exit 1
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (repo, gh)
    }

    fn task_issue() -> crate::tasks::Issue {
        crate::tasks::Issue {
            number: 12,
            title: "Fix the parser".to_string(),
            url: "https://github.com/example/repo/issues/12".to_string(),
            body: "The parser drops tokens.".to_string(),
            state: "OPEN".to_string(),
            labels: vec!["bug".to_string()],
        }
    }

    #[cfg(unix)]
    #[test]
    fn task_command_creates_a_worktree_thread_and_prompt() {
        let (repo, gh) = task_repo();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        start_issue_task_with(&mut state, &store, 12, &gh);

        assert_eq!(state.thread.title, "#12 Fix the parser");
        assert_eq!(state.thread.session_mode, SessionMode::Single);
        assert!(
            state.thread.cwd.contains("/worktrees/"),
            "the thread lives in the task worktree: {}",
            state.thread.cwd
        );
        assert!(std::path::Path::new(&state.thread.cwd).is_dir());
        assert!(state.input.contains("Work on issue #12: Fix the parser"));
        assert!(state
            .input
            .contains("https://github.com/example/repo/issues/12"));
        assert!(state.input.contains("The parser drops tokens."));
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("task #12 ready"), "{notice}");
    }

    #[cfg(unix)]
    #[test]
    fn issue_picker_enter_starts_the_selected_task() {
        let (repo, _gh) = task_repo();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        state.overlay = Overlay::IssuePicker {
            selected: 0,
            issues: vec![task_issue()],
            root: Some(repo.path().to_path_buf()),
            repo: "example/repo".to_string(),
            loading: false,
            error: None,
        };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(state.thread.title, "#12 Fix the parser");
        assert!(state.input.contains("Work on issue #12"));
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn issue_picker_shows_an_error_and_cancels_with_escape() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.issue_request = 3;
        state.overlay = Overlay::IssuePicker {
            selected: 0,
            issues: Vec::new(),
            root: None,
            repo: String::new(),
            loading: true,
            error: None,
        };
        apply_issue_picker_event(
            &mut state,
            IssuePickerEvent::Loaded {
                request: 3,
                result: Err("gh is not authenticated".to_string()),
            },
        );
        match &state.overlay {
            Overlay::IssuePicker { error, loading, .. } => {
                assert_eq!(error.as_deref(), Some("gh is not authenticated"));
                assert!(!loading);
            }
            _ => panic!("issue picker closed on an error"),
        }
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("gh is not authenticated"), "{text}");

        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[cfg(unix)]
    #[test]
    fn task_command_refuses_a_running_turn_and_a_bad_number() {
        let (repo, gh) = task_repo();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(repo.path(), &store, Vec::new());
        let original = state.thread.id.clone();
        state.running = true;
        start_issue_task_with(&mut state, &store, 12, &gh);
        assert_eq!(state.thread.id, original);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("wait for the current turn"));

        state.running = false;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/task twelve");
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("is not an issue number"));
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn file_reference_token_detects_a_mention_and_ignores_an_address() {
        assert_eq!(
            file_reference_token("explain @src/par", 16),
            Some((8, 16, "src/par".to_string()))
        );
        assert_eq!(
            file_reference_token("@README", 7),
            Some((0, 7, "README".to_string()))
        );
        assert_eq!(file_reference_token("mail a@b", 8), None);
        assert_eq!(file_reference_token("bare @", 6), None);
        assert_eq!(file_reference_token("plain text", 10), None);
        assert_eq!(
            file_reference_token("see @浙", 6),
            Some((4, 6, "浙".to_string()))
        );
    }

    #[test]
    fn file_reference_suggestions_replace_only_the_mention() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.file_ref.root = Some(state.thread.cwd.clone());
        state.file_ref.entries = vec![
            "README.md".to_string(),
            "src/main.rs".to_string(),
            "src/parser/mod.rs".to_string(),
        ];
        state.input = "explain @src/par".to_string();
        state.input_cursor = state.input.chars().count();

        let suggestions = suggestions_for(&state);
        let suggestion = suggestions
            .iter()
            .find(|suggestion| suggestion.insert == "src/parser/mod.rs")
            .expect("the ranked mention is offered");
        assert_eq!(suggestion.replace, Some((8, 16)));
        state.suggestion_index = suggestions
            .iter()
            .position(|suggestion| suggestion.insert == "src/parser/mod.rs")
            .unwrap();
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Tab),
        );
        assert_eq!(state.input, "explain @src/parser/mod.rs ");
        assert_eq!(state.input_cursor, state.input.chars().count());
    }

    #[test]
    fn file_reference_enter_completes_instead_of_sending() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.file_ref.root = Some(state.thread.cwd.clone());
        state.file_ref.entries = vec!["README.md".to_string()];
        state.input = "see @READ".to_string();
        state.input_cursor = state.input.chars().count();
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(state.input, "see @README.md ");
        assert!(
            receiver.try_recv().is_err(),
            "Enter on a mention completes it instead of sending the prompt"
        );
    }

    #[test]
    fn ordinary_text_does_not_start_a_file_index_load() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.input = "just a prompt".to_string();
        state.input_cursor = state.input.chars().count();
        ensure_file_reference_index(&mut state);
        assert!(state.file_ref.root.is_none());
        assert!(state.file_ref.entries.is_empty());
        assert!(
            composer_hint(&state).is_none(),
            "plain text keeps the composer quiet"
        );
    }

    #[test]
    fn every_slash_command_has_choices_or_a_usage_hint() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        for (command, _) in SLASH_COMMANDS {
            state.input = format!("{command} ");
            let suggestions = suggestions_for(&state);
            let hint = composer_hint(&state);
            assert!(
                !suggestions.is_empty() || hint.is_some(),
                "{command} shows no completion and no usage hint after a space"
            );
        }
        state.input = "/auth ".to_string();
        assert!(
            composer_hint(&state)
                .unwrap()
                .contains("tab or enter completes the selected choice"),
            "a command with choices advertises completion"
        );
        state.input = "/status ".to_string();
        assert!(
            composer_hint(&state).unwrap().contains("enter runs it"),
            "a command without arguments says Enter runs it"
        );
        state.input = "/status".to_string();
        assert!(
            composer_hint(&state).is_none(),
            "an unfinished command without a space stays quiet"
        );
    }

    #[test]
    fn composer_hint_matches_the_current_action() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        assert!(
            composer_hint(&state).is_none(),
            "an idle composer stays quiet"
        );

        state.running = true;
        assert!(composer_hint(&state).unwrap().contains("enter steers"));

        state.running = false;
        state.orchestration_pending = true;
        assert!(composer_hint(&state).unwrap().contains("enter queues"));

        state.orchestration_pending = false;
        enqueue_message(&mut state, &store, "later".into());
        assert!(composer_hint(&state)
            .unwrap()
            .contains("enter sends the next queued message (1 waiting)"));

        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(
            text.contains("enter sends the next queued message (1 waiting)"),
            "{text}"
        );
    }

    #[test]
    fn rewind_native_command_opens_the_native_picker() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let thread_id = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "rewind".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap()
            .id;
        store
            .lock()
            .unwrap()
            .add_message(&thread_id, 1, "user", None, None, "first prompt")
            .unwrap();
        let history = store.lock().unwrap().list_messages(&thread_id).unwrap();
        let mut state = test_state(home.path(), &store, history);
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/rewind --native",
        );
        assert!(matches!(
            state.overlay,
            Overlay::RewindPicker { native: true, .. }
        ));
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("native history"), "{text}");
    }

    #[test]
    fn native_rewind_result_restores_the_composer_and_code_prompt() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let thread_id = state.thread.id.clone();
        store
            .lock()
            .unwrap()
            .add_message(&thread_id, 1, "user", None, None, "kept")
            .unwrap();
        store
            .lock()
            .unwrap()
            .add_checkpoint(&thread_id, 1, "refs/baton/checkpoints/test/1")
            .unwrap();
        state.native_rewind_running = true;
        apply_native_rewind_event(
            &mut state,
            &store,
            NativeRewindEvent::Done {
                turn: 2,
                text: "retry prompt".to_string(),
                provider_retry_skipped: true,
            },
        );
        assert!(!state.native_rewind_running);
        assert_eq!(state.input, "retry prompt");
        assert!(state.history.iter().any(|message| message.text == "kept"));
        assert!(matches!(
            state.overlay,
            Overlay::CodeConfirm { turn: 2, .. }
        ));
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("natively"), "{notice}");
        assert!(notice.contains("pending store rewind"), "{notice}");
        assert!(notice.contains("restore code"), "{notice}");

        state.native_rewind_running = true;
        state.overlay = Overlay::None;
        apply_native_rewind_event(
            &mut state,
            &store,
            NativeRewindEvent::Failed("boom".to_string()),
        );
        assert!(!state.native_rewind_running);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("native rewind failed: boom"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn native_rewind_refuses_unsupported_threads() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.current_provider = ProviderId::Cursor;
        start_native_rewind(&mut state, &store, 1, "prompt".to_string());
        assert!(!state.native_rewind_running);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("Codex and OpenCode-only"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn fork_command_branches_the_conversation_and_opens_the_new_thread() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let source_id = state.thread.id.clone();
        {
            let guard = store.lock().unwrap();
            guard
                .set_thread_permission_mode(&source_id, PermissionMode::Plan)
                .unwrap();
            guard
                .set_thread_goal(&source_id, Some("fork goal"), false)
                .unwrap();
            guard
                .add_message(&source_id, 1, "user", Some("claude"), None, "hello")
                .unwrap();
            guard
                .add_message(&source_id, 1, "assistant", Some("claude"), None, "hi")
                .unwrap();
        }
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/fork branched");

        assert_ne!(state.thread.id, source_id);
        assert_eq!(state.thread.title, "branched");
        assert_eq!(state.permission_mode, PermissionMode::Plan);
        assert_eq!(state.goal.as_deref(), Some("fork goal"));
        assert_eq!(state.history.len(), 2);
        assert!(state.notice.as_deref().unwrap_or("").contains("forked"));
        assert!(store
            .lock()
            .unwrap()
            .get_thread(&source_id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn fork_command_refuses_an_unsaved_draft() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/new draft");
        let draft_id = state.thread.id.clone();
        let before = store.lock().unwrap().list_threads(None).unwrap().len();

        handle_command(&mut state, &store, &engine_command_sender, "/fork");

        assert_eq!(state.thread.id, draft_id);
        let notice = state.notice.as_deref().unwrap_or("");
        assert!(notice.contains("nothing to fork yet"), "{notice}");
        let after = store.lock().unwrap().list_threads(None).unwrap().len();
        assert_eq!(before, after, "a draft fork must not create a thread");
    }

    #[test]
    fn fork_command_can_stop_at_a_completed_turn() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let source_id = state.thread.id.clone();
        {
            let guard = store.lock().unwrap();
            for turn in 1..=2 {
                guard
                    .add_message(
                        &source_id,
                        turn,
                        "user",
                        Some("claude"),
                        None,
                        &format!("user {turn}"),
                    )
                    .unwrap();
                guard
                    .add_message(
                        &source_id,
                        turn,
                        "assistant",
                        Some("claude"),
                        None,
                        &format!("assistant {turn}"),
                    )
                    .unwrap();
                guard
                    .start_turn_record(&source_id, turn, ProviderId::Claude, None)
                    .unwrap();
                guard
                    .finish_turn_record(&source_id, turn, TurnPhase::Completed, None)
                    .unwrap();
            }
        }
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/fork --turn 1 branched one",
        );

        assert_ne!(state.thread.id, source_id);
        assert_eq!(state.thread.title, "branched one");
        assert_eq!(state.history.len(), 2);
        assert!(state.history.iter().all(|message| message.turn == 1));
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("through turn 1"));
    }

    #[test]
    fn up_arrow_recalls_project_prompt_history() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        submit(
            &mut state,
            &store,
            &engine_command_sender,
            "first prompt".to_string(),
        );
        submit(
            &mut state,
            &store,
            &engine_command_sender,
            "second prompt".to_string(),
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_prompt_history(&state.thread.cwd)
                .unwrap(),
            vec!["first prompt", "second prompt"],
            "submits persist to the project history"
        );

        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(&mut state, &store, &engine_command_sender, key(KeyCode::Up));
        assert_eq!(
            state.input, "second prompt",
            "Up on an empty composer recalls the newest prompt"
        );
        handle_key(&mut state, &store, &engine_command_sender, key(KeyCode::Up));
        assert_eq!(state.input, "first prompt", "Up again walks back");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        assert_eq!(state.input, "second prompt", "Down walks forward");
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        assert_eq!(
            state.input, "",
            "Down past the newest returns to an empty composer"
        );

        // editing exits recall mode; Up then scrolls instead
        handle_key(&mut state, &store, &engine_command_sender, key(KeyCode::Up));
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('x')),
        );
        let scrolled = state.scroll_offset;
        handle_key(&mut state, &store, &engine_command_sender, key(KeyCode::Up));
        assert_eq!(
            state.scroll_offset,
            scrolled + 1,
            "Up with edited input scrolls the transcript"
        );
    }

    fn sample_report(thread_id: Option<String>) -> RunReport {
        RunReport {
            run_id: "abcdef1234567890".to_string(),
            goal: "split the work".to_string(),
            coordinator_provider: ProviderId::Codex,
            coordinator_model: "gpt-test".to_string(),
            summary: Some("two independent workers".to_string()),
            plan: crate::orchestrate::Plan {
                summary: Some("two independent workers".to_string()),
                role_defaults_applied: false,
                tasks: vec![
                    crate::orchestrate::PlanTask {
                        title: "worker one".to_string(),
                        provider: "codex".to_string(),
                        model: None,
                        effort: None,
                        prompt: "do one".to_string(),
                    },
                    crate::orchestrate::PlanTask {
                        title: "worker two".to_string(),
                        provider: "claude".to_string(),
                        model: None,
                        effort: None,
                        prompt: "do two".to_string(),
                    },
                ],
            },
            repo_root: Some(std::path::PathBuf::from("/tmp/repo")),
            dirty_source: false,
            status: "completed".to_string(),
            archived_at: None,
            tasks: vec![
                crate::orchestrate::WorkerResult {
                    id: "task-1".to_string(),
                    title: "worker one".to_string(),
                    provider: ProviderId::Codex,
                    model: "gpt-test".to_string(),
                    effort: None,
                    prompt: "do one".to_string(),
                    worktree: Some(crate::worktree::WorktreeInfo {
                        repo_root: std::path::PathBuf::from("/tmp/repo"),
                        path: std::path::PathBuf::from("/tmp/worktrees/run/worker-one"),
                        branch: "baton/run/worker-one".to_string(),
                        base_ref: "HEAD".to_string(),
                        shared_paths: Vec::new(),
                    }),
                    commit: Some("0123456789abcdef".to_string()),
                    snapshot: None,
                    thread_id,
                    status: "completed".to_string(),
                    text: Some("one is done".to_string()),
                    error: None,
                    review_status: None,
                    review_text: None,
                    reviewed_at: None,
                    pr_url: None,
                    merged_at: None,
                    created_at: String::new(),
                    finished_at: String::new(),
                },
                crate::orchestrate::WorkerResult {
                    id: "task-2".to_string(),
                    title: "worker two".to_string(),
                    provider: ProviderId::Claude,
                    model: "claude-test".to_string(),
                    effort: None,
                    prompt: "do two".to_string(),
                    worktree: None,
                    commit: None,
                    snapshot: None,
                    thread_id: None,
                    status: "failed".to_string(),
                    text: None,
                    error: Some("boom".to_string()),
                    review_status: None,
                    review_text: None,
                    reviewed_at: None,
                    pr_url: None,
                    merged_at: None,
                    created_at: String::new(),
                    finished_at: String::new(),
                },
            ],
        }
    }

    fn sample_integrate_report() -> IntegrateReport {
        IntegrateReport {
            run_id: "abcdef1234567890".to_string(),
            repo_root: std::path::PathBuf::from("/tmp/repo"),
            merged: vec![crate::orchestrate::IntegratedTask {
                index: 1,
                title: "worker one".to_string(),
                branch: "baton/run/worker-one".to_string(),
                commit: "0123456789abcdef".to_string(),
                merge_commit: "fedcba9876543210".to_string(),
            }],
            skipped: Vec::new(),
            conflict: None,
        }
    }

    fn sample_ship_report() -> ShipReport {
        ShipReport {
            run_id: "abcdef1234567890".to_string(),
            repo_root: std::path::PathBuf::from("/tmp/repo"),
            remote: "origin".to_string(),
            base: "main".to_string(),
            opened: vec![crate::orchestrate::ShippedTask {
                index: 1,
                title: "worker one".to_string(),
                branch: "baton/run/worker-one".to_string(),
                commit: "0123456789abcdef".to_string(),
                pr_url: "https://github.com/example/repo/pull/1".to_string(),
            }],
            skipped: Vec::new(),
            failed: Vec::new(),
        }
    }

    #[test]
    fn runs_command_hides_archived_runs_unless_all_is_requested() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        {
            let guard = store.lock().unwrap();
            for (id, goal) in [
                ("run-active", "active goal"),
                ("run-archived", "archived goal"),
            ] {
                guard
                    .create_orchestration_run(
                        id,
                        goal,
                        ProviderId::Codex,
                        "model-1",
                        None,
                        "{}",
                        false,
                    )
                    .unwrap();
                guard.finish_orchestration_run(id, "completed").unwrap();
            }
            guard.archive_orchestration_run("run-archived").unwrap();
        }

        handle_command(&mut state, &store, &engine_command_sender, "/runs");
        let Overlay::RunPicker { runs, .. } = &state.overlay else {
            panic!("expected the run picker");
        };
        let labels = runs
            .iter()
            .map(|run| run.label.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(labels.contains("active goal"), "{labels}");
        assert!(!labels.contains("archived goal"), "{labels}");

        handle_command(&mut state, &store, &engine_command_sender, "/runs --all");
        let Overlay::RunPicker { runs, .. } = &state.overlay else {
            panic!("expected the run picker");
        };
        let labels = runs
            .iter()
            .map(|run| run.label.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(labels.contains("active goal"), "{labels}");
        assert!(labels.contains("archived goal (archived)"), "{labels}");
    }

    #[test]
    fn inbox_lists_attention_threads_and_opens_the_selected_one() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let target = {
            let guard = store.lock().unwrap();
            let thread = guard
                .create_thread(NewThread {
                    title: "failed task".to_string(),
                    cwd: home.path().to_string_lossy().to_string(),
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap();
            guard
                .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
                .unwrap();
            guard
                .finish_turn_record(&thread.id, 1, TurnPhase::Failed, Some("boom"))
                .unwrap();
            guard.enqueue_message(&thread.id, "follow-up").unwrap();
            thread
        };
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/inbox");
        let Overlay::InboxPicker { items, .. } = &state.overlay else {
            panic!("expected the inbox picker");
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].thread_id, target.id);
        assert!(items[0].reasons.contains(&"turn failed".to_string()));
        assert!(items[0].reasons.contains(&"1 queued".to_string()));

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert_eq!(state.thread.id, target.id);
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.notice.as_deref(), Some("opened failed task"));
    }

    #[test]
    fn orchestration_report_a_archives_and_closes_the_run() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        {
            let guard = store.lock().unwrap();
            guard
                .create_orchestration_run(
                    "abcdef1234567890",
                    "goal",
                    ProviderId::Codex,
                    "model",
                    None,
                    "{}",
                    false,
                )
                .unwrap();
            guard
                .finish_orchestration_run("abcdef1234567890", "completed")
                .unwrap();
        }
        state.orchestration_report = Some(sample_report(None));
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('a')),
        );
        assert!(state.orchestration_report.is_none());
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("archived run abcdef12"),
            "notice: {:?}",
            state.notice
        );
        let runs = store.lock().unwrap().list_orchestration_runs(10).unwrap();
        assert!(runs[0].archived_at.is_some());
    }

    #[test]
    fn runs_command_lists_and_reopens_stored_runs() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let now = "2026-11-12T00:00:00.000Z";
        {
            let guard = store.lock().unwrap();
            guard
                .create_orchestration_run(
                    "run-12345678",
                    "fix the bug",
                    ProviderId::Codex,
                    "model-1",
                    Some("one worker"),
                    r#"{"tasks":[]}"#,
                    false,
                )
                .unwrap();
            guard
                .add_orchestration_task(
                    "task-1",
                    "run-12345678",
                    1,
                    "answer",
                    ProviderId::Codex,
                    "model-1",
                    "fix it",
                    None,
                    None,
                    None,
                    None,
                    "completed",
                    Some("fixed"),
                    None,
                    now,
                    Some(now),
                    None,
                    None,
                    None,
                )
                .unwrap();
            guard
                .finish_orchestration_run("run-12345678", "completed")
                .unwrap();
        }

        handle_command(&mut state, &store, &engine_command_sender, "/runs");
        let Overlay::RunPicker { runs, .. } = &state.overlay else {
            panic!("expected the run picker");
        };
        assert!(
            runs.iter().any(|run| run.label.contains("run-1234")),
            "runs: {:?}",
            runs.iter().map(|run| &run.label).collect::<Vec<_>>()
        );

        handle_command(&mut state, &store, &engine_command_sender, "/runs run-1234");
        let report = state.orchestration_report.as_ref().expect("report opened");
        assert_eq!(report.run_id, "run-12345678");
        assert_eq!(report.status, "completed");
        assert_eq!(report.tasks.len(), 1);
        assert_eq!(report.tasks[0].title, "answer");
        assert_eq!(report.tasks[0].text.as_deref(), Some("fixed"));
    }

    #[test]
    fn dirty_confirm_overlay_renders_the_choices() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.overlay = Overlay::DirtyConfirm {
            goal: "fix the bug".to_string(),
            max_tasks: 4,
            plan_file: None,
        };
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("source checkout has uncommitted changes"));
        assert!(text.contains("workers receive a snapshot"));
        assert!(text.contains("run single harness"));
    }

    #[test]
    fn effective_permission_uses_the_provider_default_until_overridden() {
        assert_eq!(
            effective_permission_mode(PermissionMode::Default, PermissionMode::BypassPermissions),
            PermissionMode::BypassPermissions
        );
        assert_eq!(
            effective_permission_mode(PermissionMode::Plan, PermissionMode::BypassPermissions),
            PermissionMode::Plan
        );
    }

    #[test]
    fn banner_shows_version_cwd_mode_and_permissions() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        state.permission_mode = PermissionMode::BypassPermissions;
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains(">_ baton v"), "{text}");
        assert!(text.contains("permissions: YOLO mode"), "{text}");
        assert!(text.contains("orchestrate"), "{text}");
        assert!(text.contains("thread"), "{text}");
        assert!(text.contains(&state.thread.cwd), "{text}");
    }

    #[test]
    fn orchestrate_banner_labels_the_visible_model_as_thread_harness() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"planner":{"provider":"codex","model":"plan-model"}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        state.thread.current_provider = ProviderId::Claude;
        state.thread.current_model = Some("thread-model".to_string());
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("orchestrate · thread claude/thread-model"), "{text}");
        assert!(!text.contains("coordinator claude/thread-model"), "{text}");
    }

    #[test]
    fn banner_shows_single_harness_and_billing() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Single;
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("single"), "{text}");
        assert!(text.contains("codex") || text.contains("claude"), "{text}");
        assert!(text.contains("billing:"), "{text}");
    }

    #[test]
    fn orchestrate_mode_shows_badge_and_placeholder() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("orchestrate"), "{text}");
        assert!(text.contains("baton will split the work"), "{text}");

        state.thread.session_mode = SessionMode::Single;
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(!text.contains("baton will split the work"), "{text}");
        assert!(text.contains("Ask anything..."), "{text}");
    }

    #[test]
    fn orchestrate_mode_routes_git_prompts_away_from_single_turns() {
        let repo = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(init.success());
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        state.thread.session_mode = SessionMode::Orchestrate;
        state.orchestration_pending = true;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "hello".to_string(),
            false,
        );
        assert!(
            state.notice.as_deref().unwrap_or("").contains("queued"),
            "notice: {:?}",
            state.notice
        );
        assert_eq!(state.queued_messages, vec!["hello".to_string()]);
        assert!(
            receiver.try_recv().is_err(),
            "a git repository prompt must not fall through to the single-harness engine"
        );
    }

    #[test]
    fn dirty_source_prompts_before_orchestration() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(output.status.success());
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.path().join("tracked.txt"), "dirty\n").unwrap();

        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        state.thread.session_mode = SessionMode::Orchestrate;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();

        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "fix the bug".to_string(),
            false,
        );
        assert!(!state.orchestration_pending);
        assert!(
            matches!(state.overlay, Overlay::DirtyConfirm { .. }),
            "dirty source must ask before orchestration"
        );
        assert!(receiver.try_recv().is_err(), "no turn may start yet");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Char('s'),
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            matches!(receiver.try_recv(), Ok(EngineCommand::Submit { .. })),
            "s must run a single harness"
        );

        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "fix the bug".to_string(),
            false,
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Esc,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.input, "fix the bug");
    }

    #[test]
    fn greeting_detection_is_narrow() {
        assert!(orchestrate::is_conversational_greeting("hi"));
        assert!(orchestrate::is_conversational_greeting(" hello! "));
        assert!(orchestrate::is_conversational_greeting("thanks."));
        assert!(!orchestrate::is_conversational_greeting(
            "hi, fix the tests"
        ));
        assert!(!orchestrate::is_conversational_greeting("fix the bug"));
    }

    #[test]
    fn orchestrate_command_routes_a_greeting_to_one_turn() {
        let repo = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(init.success());
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        state.thread.session_mode = SessionMode::Orchestrate;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/orchestrate hi",
        );
        assert!(!state.orchestration_pending);
        assert!(
            matches!(
                receiver.try_recv(),
                Ok(EngineCommand::Submit { ref text, .. }) if text == "hi"
            ),
            "a greeting should use one turn"
        );
    }

    #[test]
    fn greeting_in_orchestrate_mode_uses_a_single_turn() {
        let repo = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(init.success());
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.cwd = repo.path().to_string_lossy().to_string();
        state.thread.session_mode = SessionMode::Orchestrate;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "hi".to_string(),
            false,
        );
        assert!(!state.orchestration_pending);
        assert!(
            matches!(receiver.try_recv(), Ok(EngineCommand::Submit { .. })),
            "a greeting should run a normal single turn"
        );
    }

    #[test]
    fn orchestrate_mode_falls_back_to_single_outside_git() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.thread.session_mode = SessionMode::Orchestrate;
        let (engine_command_sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        dispatch_message(
            &mut state,
            &store,
            &engine_command_sender,
            "fix the bug".to_string(),
            false,
        );
        assert!(!state.orchestration_pending);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("needs a git repository"),
            "notice: {:?}",
            state.notice
        );
        assert!(
            matches!(receiver.try_recv(), Ok(EngineCommand::Submit { .. })),
            "the prompt falls back to the single-harness engine"
        );
    }

    #[test]
    fn orchestration_coordinator_role_matches_the_goal_and_plan_source() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"orchestrator":{"provider":"claude","model":"orch-model"},"planner":{"provider":"codex","model":"plan-model"}}}"#,
        )
        .unwrap();
        let plan_path = home.path().join("plan.json");
        let planner = load_orchestration_coordinator(home.path(), "fix it", None).unwrap();
        assert_eq!(planner.provider, ProviderId::Codex);
        assert_eq!(planner.model, "plan-model");
        let greeting = load_orchestration_coordinator(home.path(), "hi", None).unwrap();
        assert_eq!(greeting.provider, ProviderId::Claude);
        assert_eq!(greeting.model, "orch-model");
        let explicit_plan =
            load_orchestration_coordinator(home.path(), "hi", Some(&plan_path)).unwrap();
        assert_eq!(explicit_plan.provider, ProviderId::Codex);
        assert_eq!(explicit_plan.model, "plan-model");
    }

    #[test]
    fn ctrl_c_cancels_orchestration_without_exiting() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_pending = true;
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Char('c'),
                modifiers: KeyModifiers::CONTROL,
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert!(!state.quit);
        assert!(state.exit_armed.is_none());
        assert!(state.orchestration_cancelling);
        assert!(state.orchestration_cancel.load(Ordering::Relaxed));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("cancelling orchestration"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn orchestrate_mode_toggles_and_is_persisted() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        assert_eq!(state.thread.session_mode, SessionMode::Single);

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/orchestrate on",
        );
        assert_eq!(state.thread.session_mode, SessionMode::Orchestrate);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_thread(&state.thread.id)
                .unwrap()
                .unwrap()
                .session_mode,
            SessionMode::Orchestrate
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/orchestrate off",
        );
        assert_eq!(state.thread.session_mode, SessionMode::Single);
    }

    #[test]
    fn new_thread_defaults_to_orchestrate_mode() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_command(&mut state, &store, &engine_command_sender, "/new");
        assert_eq!(state.thread.session_mode, SessionMode::Orchestrate);
    }

    #[test]
    fn switching_harness_returns_to_single_mode() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.set_session_mode(&store, SessionMode::Orchestrate);
        handle_command(&mut state, &store, &engine_command_sender, "/switch claude");
        assert_eq!(state.thread.session_mode, SessionMode::Single);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_thread(&state.thread.id)
                .unwrap()
                .unwrap()
                .session_mode,
            SessionMode::Single
        );
    }

    #[test]
    fn orchestrate_args_parse_goal_and_flags() {
        let parsed = parse_orchestrate_args(&[
            "--max-tasks".to_string(),
            "2".to_string(),
            "split".to_string(),
            "the".to_string(),
            "work".to_string(),
        ])
        .unwrap();
        assert_eq!(parsed.goal, "split the work");
        assert_eq!(parsed.max_tasks, 2);
        assert_eq!(parsed.plan_file, None);
        assert!(!parsed.plan_only);

        let parsed = parse_orchestrate_args(&[
            "--plan-file".to_string(),
            "plan.json".to_string(),
            "--max-tasks".to_string(),
            "99".to_string(),
            "goal".to_string(),
        ])
        .unwrap();
        assert_eq!(parsed.max_tasks, 16, "task count is capped");
        assert_eq!(parsed.plan_file.as_deref(), Some("plan.json"));
        assert!(!parsed.plan_only);

        let preview = parse_orchestrate_args(&[
            "--plan-only".to_string(),
            "preview".to_string(),
            "this".to_string(),
        ])
        .unwrap();
        assert!(preview.plan_only);
        assert_eq!(preview.goal, "preview this");

        assert!(parse_orchestrate_args(&[]).is_err());
        assert!(parse_orchestrate_args(&[
            "--max-tasks".to_string(),
            "many".to_string(),
            "goal".to_string()
        ])
        .is_err());
        assert!(
            parse_orchestrate_args(&["--plan-file".to_string(), "plan.json".to_string()]).is_ok(),
            "a plan file alone is a valid run"
        );
        for flag in ["--provider", "--model", "--effort"] {
            let error = parse_orchestrate_args(&[
                flag.to_string(),
                "value".to_string(),
                "goal".to_string(),
            ])
            .unwrap_err();
            assert!(error.contains("uses role settings"), "{error}");
        }
    }

    #[test]
    fn orchestration_preview_event_renders_and_escape_restores_the_goal() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let plan = sample_report(None).plan;
        state.orchestration_pending = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Preview(Box::new(OrchestrationPreview {
                goal: "split the work".to_string(),
                plan,
                coordinator: ProviderId::Codex,
                coordinator_model: "gpt-test".to_string(),
                dirty_source: true,
            })),
        );
        assert!(!state.orchestration_pending);
        assert!(matches!(
            state.overlay,
            Overlay::OrchestrationPreview { .. }
        ));
        let text = buffer_lines(&render_state(&state, 120, 40)).join("\n");
        assert!(text.contains("plan preview"), "{text}");
        assert!(text.contains("worker one"), "{text}");
        assert!(text.contains("gpt-test"), "{text}");
        assert!(text.contains("source is dirty"), "{text}");

        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            KeyEvent {
                code: KeyCode::Esc,
                modifiers: KeyModifiers::empty(),
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::empty(),
            },
        );
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.input, "split the work");
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("plan cancelled"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn preview_plan_file_round_trips_the_resolved_plan() {
        let home = tempfile::tempdir().unwrap();
        let plan = sample_report(None).plan;
        let path = write_preview_plan(home.path(), &plan).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let parsed = crate::orchestrate::parse_plan(&text, 4).unwrap();
        assert_eq!(parsed.summary, plan.summary);
        assert_eq!(parsed.tasks.len(), plan.tasks.len());
        assert_eq!(parsed.tasks[0].title, plan.tasks[0].title);
    }

    #[test]
    fn orchestration_events_update_state() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_pending = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Done(Box::new(sample_report(None))),
        );
        assert!(!state.orchestration_pending);
        assert_eq!(state.orchestration_report.as_ref().unwrap().tasks.len(), 2);
        assert!(state.notice.as_deref().unwrap_or("").contains("completed"));

        state.orchestration_pending = true;
        apply_orchestration_event(&mut state, OrchestrationEvent::Failed("boom".to_string()));
        assert!(!state.orchestration_pending);
        assert!(state.orchestration_report.is_none());
        assert!(state.notice.as_deref().unwrap_or("").contains("boom"));
    }

    #[test]
    fn orchestration_report_keys_scroll_select_and_close() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        assert_eq!(state.orchestration_selected, 1);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        assert_eq!(
            state.orchestration_selected, 1,
            "selection stops at the last worker"
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::PageDown),
        );
        assert_eq!(state.orchestration_scroll, 10);
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(
            state.orchestration_report.is_none(),
            "esc closes the report"
        );
        assert_eq!(state.orchestration_selected, 0);
        assert_eq!(state.orchestration_scroll, 0);
    }

    #[test]
    fn orchestration_report_enter_opens_worker_thread() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let worker = store
            .lock()
            .unwrap()
            .create_thread(NewThread {
                title: "worker one".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                current_provider: ProviderId::Codex,
                current_model: Some("gpt-test".to_string()),
            })
            .unwrap();
        state.orchestration_report = Some(sample_report(Some(worker.id.clone())));
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let enter = KeyEvent {
            code: KeyCode::Enter,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };
        handle_key(&mut state, &store, &engine_command_sender, enter);
        assert!(state.orchestration_report.is_none());
        assert_eq!(
            state.thread.id, worker.id,
            "enter switches to the worker thread"
        );
        assert_eq!(state.thread.current_provider, ProviderId::Codex);
    }

    #[test]
    fn orchestration_progress_renders_worker_states() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_pending = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Progress(OrchestrationProgress::PlanReady {
                summary: Some("two workers".to_string()),
                tasks: vec![
                    crate::orchestrate::PlanTask {
                        title: "first task".to_string(),
                        provider: "codex".to_string(),
                        model: None,
                        effort: None,
                        prompt: "one".to_string(),
                    },
                    crate::orchestrate::PlanTask {
                        title: "second task".to_string(),
                        provider: "claude".to_string(),
                        model: None,
                        effort: None,
                        prompt: "two".to_string(),
                    },
                ],
            }),
        );
        assert_eq!(state.orchestration_workers.len(), 2);
        assert_eq!(state.orchestration_workers[0].status, "queued");
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Progress(OrchestrationProgress::WorkerStarted {
                index: 1,
                title: "first task".to_string(),
                provider: ProviderId::Codex,
                model: "gpt-test".to_string(),
                worktree: Some(std::path::PathBuf::from("/tmp/worktree")),
            }),
        );
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Progress(OrchestrationProgress::WorkerFinished {
                index: 2,
                title: "second task".to_string(),
                status: "failed".to_string(),
                commit: None,
                error: Some("boom".to_string()),
            }),
        );
        assert_eq!(state.orchestration_workers[0].status, "running");
        assert_eq!(state.orchestration_workers[1].status, "failed");
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("Orchestrating"), "{text}");
        assert!(
            text.contains("[1] first task · codex/gpt-test · running"),
            "{text}"
        );
        assert!(text.contains("[2] second task"), "{text}");
        assert!(text.contains("failed · boom"), "{text}");
    }

    #[test]
    fn orchestration_report_i_confirms_before_integrating() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('i')),
        );
        assert!(state.orchestration_confirm_integrate);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("merge 1 worker"),
            "notice: {:?}",
            state.notice
        );
        let buffer = render_state(&state, 100, 30);
        assert!(buffer_lines(&buffer).join("\n").contains("enter confirms"));

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(!state.orchestration_confirm_integrate);
        assert!(
            state.orchestration_report.is_some(),
            "esc only cancels the merge"
        );
    }

    #[test]
    fn orchestration_integration_event_updates_state_and_renders() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        state.orchestration_integrating = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Integrated(Box::new(sample_integrate_report())),
        );
        assert!(!state.orchestration_integrating);
        assert!(!state.orchestration_confirm_integrate);
        assert!(state.orchestration_integrate_report.is_some());
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("integration done"),
            "notice: {:?}",
            state.notice
        );
        let buffer = render_state(&state, 100, 40);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("integration: done"), "{text}");
        assert!(text.contains("merged [1] worker one -> fedcba98"), "{text}");

        state.orchestration_integrating = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::IntegrateFailed("boom".to_string()),
        );
        assert!(!state.orchestration_integrating);
        assert!(state.notice.as_deref().unwrap_or("").contains("boom"));
    }

    #[test]
    fn orchestration_report_p_confirms_before_shipping() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let key = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::empty(),
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::empty(),
        };

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Char('p')),
        );
        assert!(state.orchestration_confirm_ship);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("open pull requests"),
            "notice: {:?}",
            state.notice
        );
        let buffer = render_state(&state, 120, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("enter confirms"), "{text}");
        assert!(text.contains("open PRs"), "{text}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Esc),
        );
        assert!(!state.orchestration_confirm_ship);
        assert!(
            state.orchestration_report.is_some(),
            "esc only cancels the ship prompt"
        );
        let buffer = render_state(&state, 120, 30);
        assert!(buffer_lines(&buffer).join("\n").contains("p PRs"));
    }

    #[test]
    fn orchestration_ship_event_updates_pr_links_and_report() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        state.orchestration_shipping = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::Shipped(Box::new(sample_ship_report())),
        );
        assert!(!state.orchestration_shipping);
        assert!(!state.orchestration_confirm_ship);
        assert!(state.orchestration_ship_report.is_some());
        assert_eq!(
            state.orchestration_report.as_ref().unwrap().tasks[0]
                .pr_url
                .as_deref(),
            Some("https://github.com/example/repo/pull/1")
        );
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("ship done: 1 PR"),
            "notice: {:?}",
            state.notice
        );
        let buffer = render_state(&state, 120, 40);
        let text = buffer_lines(&buffer).join("\n");
        assert!(
            text.contains("pr: https://github.com/example/repo/pull/1"),
            "{text}"
        );
        assert!(text.contains("ship: done"), "{text}");

        state.orchestration_shipping = true;
        apply_orchestration_event(
            &mut state,
            OrchestrationEvent::ShipFailed("no git remote".to_string()),
        );
        assert!(!state.orchestration_shipping);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("no git remote"),
            "notice: {:?}",
            state.notice
        );
    }

    #[test]
    fn orchestration_report_renders_a_worker_question() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut report = sample_report(None);
        report.status = "needs_input".to_string();
        report.tasks[0].status = "needs_input".to_string();
        report.tasks[0].text = Some("BATON_QUESTION: approve the worker change?".to_string());
        state.orchestration_report = Some(report);
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("needs_input"), "{text}");
        assert!(
            text.contains("question: approve the worker change?"),
            "{text}"
        );
    }

    #[test]
    fn orchestration_report_r_asks_before_running_the_reviewer() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        handle_orchestration_key(&mut state, &store, key(KeyCode::Char('r')));
        assert!(state.orchestration_confirm_review);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("run the reviewer over 1"),
            "{:?}",
            state.notice
        );
        handle_orchestration_key(&mut state, &store, key(KeyCode::Esc));
        assert!(!state.orchestration_confirm_review);
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("review cancelled"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn orchestration_report_renders_a_blocked_review() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let mut report = sample_report(None);
        report.status = "needs_review".to_string();
        report.tasks[0].review_status = Some("request_changes".to_string());
        report.tasks[0].review_text =
            Some("REQUEST_CHANGES\nThe error path is untested.".to_string());
        state.orchestration_report = Some(report);
        let text = buffer_lines(&render_state(&state, 100, 30)).join("\n");
        assert!(text.contains("needs_review"), "{text}");
        assert!(text.contains("review: request_changes"), "{text}");
        assert!(text.contains("The error path is untested."), "{text}");
    }

    #[test]
    fn orchestration_report_renders_workers_and_hints() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        state.orchestration_report = Some(sample_report(None));
        let buffer = render_state(&state, 100, 30);
        let text = buffer_lines(&buffer).join("\n");
        assert!(text.contains("orchestration abcdef12 completed"), "{text}");
        assert!(text.contains("worker one"), "{text}");
        assert!(text.contains("worker two"), "{text}");
        assert!(text.contains("commit: 01234567"), "{text}");
        assert!(text.contains("esc closes"), "{text}");
        assert!(text.contains("boom"), "{text}");
    }
    #[test]
    fn queue_send_edit_and_move_control_the_durable_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, mut engine_command_receiver) =
            tokio::sync::mpsc::unbounded_channel();
        for text in ["first", "second", "third"] {
            store
                .lock()
                .unwrap()
                .enqueue_message(&state.thread.id, text)
                .unwrap();
        }
        state.queued_messages = store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap();

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/queue move 1 3",
        );
        assert_eq!(state.queued_messages, vec!["second", "third", "first"]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["second", "third", "first"],
            "the move is durable, not only in the state"
        );

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/queue edit 2 rewritten prompt",
        );
        assert_eq!(
            state.queued_messages,
            vec!["second", "rewritten prompt", "first"]
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["second", "rewritten prompt", "first"]
        );

        handle_command(&mut state, &store, &engine_command_sender, "/queue send 2");
        assert_eq!(state.queued_messages, vec!["second", "first"]);
        let command = engine_command_receiver
            .try_recv()
            .expect("send dispatches the item");
        match command {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "rewritten prompt"),
            _ => panic!("expected a submit for the sent item"),
        }
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["second", "first"],
            "a sent item leaves the durable queue"
        );
    }

    #[test]
    fn queue_rejects_out_of_range_positions_and_keeps_the_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        store
            .lock()
            .unwrap()
            .enqueue_message(&state.thread.id, "only")
            .unwrap();
        state.queued_messages = store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap();

        handle_command(&mut state, &store, &engine_command_sender, "/queue send 9");
        assert_eq!(state.queued_messages, vec!["only"]);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("usage: /queue send"));

        handle_command(
            &mut state,
            &store,
            &engine_command_sender,
            "/queue move 1 4",
        );
        assert_eq!(state.queued_messages, vec!["only"]);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("usage: /queue move"));
    }

    fn queue_fixture(
        items: &[&str],
    ) -> (
        tempfile::TempDir,
        Arc<Mutex<BatonStore>>,
        TuiState,
        tokio::sync::mpsc::UnboundedSender<EngineCommand>,
        tokio::sync::mpsc::UnboundedReceiver<EngineCommand>,
    ) {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        for text in items {
            store
                .lock()
                .unwrap()
                .enqueue_message(&state.thread.id, text)
                .unwrap();
        }
        state.queued_messages = store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap();
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        (home, store, state, sender, receiver)
    }

    #[test]
    fn agents_command_lists_task_and_agent_tool_calls() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        state.history = vec![
            crate::store::MessageRow {
                id: 1,
                thread_id: state.thread.id.clone(),
                turn: 1,
                role: "tool".to_string(),
                provider: Some("claude".to_string()),
                model: None,
                text: "✓ Task Explore the parser".to_string(),
                created_at: String::new(),
            },
            crate::store::MessageRow {
                id: 2,
                thread_id: state.thread.id.clone(),
                turn: 2,
                role: "tool".to_string(),
                provider: Some("claude".to_string()),
                model: None,
                text: "✗ Agent Review docs".to_string(),
                created_at: String::new(),
            },
            crate::store::MessageRow {
                id: 3,
                thread_id: state.thread.id.clone(),
                turn: 2,
                role: "tool".to_string(),
                provider: Some("claude".to_string()),
                model: None,
                text: "✓ shell cargo test".to_string(),
                created_at: String::new(),
            },
        ];
        state.tool_lines.push(ToolLine {
            id: Some("live".to_string()),
            label: "Task Run tests".to_string(),
            status: ToolStatus::Running,
        });

        handle_command(&mut state, &store, &sender, "/agents");
        let Overlay::AgentsPicker { entries, selected } = &state.overlay else {
            panic!("expected the agents picker");
        };
        assert_eq!(*selected, 0);
        assert_eq!(entries.len(), 3);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        for value in [
            "subagents · 3",
            "Explore the parser",
            "Review docs",
            "Run tests",
            "running",
            "turn 1",
        ] {
            assert!(text.contains(value), "{value} missing: {text}");
        }
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("copied subagent: Task Run tests"),
            "{:?}",
            state.notice
        );
        handle_key(&mut state, &store, &sender, key(KeyCode::Esc));
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn agents_command_prefers_persisted_subagent_rows() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        store
            .lock()
            .unwrap()
            .add_subagent(
                &state.thread.id,
                3,
                "claude",
                Some("toolu_1"),
                "Explore",
                Some("Find the parser"),
                "done",
                "2026-01-01T00:00:00Z",
                Some("2026-01-01T00:01:00Z"),
            )
            .unwrap();
        handle_command(&mut state, &store, &sender, "/agents");
        let Overlay::AgentsPicker { entries, .. } = &state.overlay else {
            panic!("expected the agents picker");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Explore · Find the parser");
        assert_eq!(entries[0].status, "done");
        assert_eq!(entries[0].turn, 3);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("Explore · Find the parser"), "{text}");
        assert!(text.contains("turn 3"), "{text}");
    }

    #[test]
    fn live_subagent_events_feed_agents_picker() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        apply_turn_event(
            &mut state,
            TurnEvent::SubagentStarted {
                id: Some("s1".into()),
                name: "Explore".into(),
                detail: Some("Find the parser".into()),
            },
        );
        handle_command(&mut state, &store, &sender, "/agents");
        let Overlay::AgentsPicker { entries, .. } = &state.overlay else {
            panic!("expected the agents picker");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Explore · Find the parser");
        assert_eq!(entries[0].status, "running");
        assert!(entries[0].live);
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("running · live"), "{text}");

        apply_turn_event(
            &mut state,
            TurnEvent::SubagentFinished {
                id: Some("s1".into()),
                name: "Explore".into(),
                status: "done".into(),
                detail: Some("found the parser".into()),
            },
        );
        assert_eq!(state.live_subagents.len(), 1);
        assert_eq!(state.live_subagents[0].status, "done");
        assert_eq!(
            state.live_subagents[0].label,
            "Explore · found the parser"
        );
        handle_command(&mut state, &store, &sender, "/agents");
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        assert!(text.contains("done · live"), "{text}");

        apply_turn_event(
            &mut state,
            TurnEvent::TurnCompleted {
                final_text: "done".into(),
                usage: None,
                native_session_id: None,
                rollout_path: None,
            },
        );
        assert!(state.live_subagents.is_empty());
        handle_command(&mut state, &store, &sender, "/agents");
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("no subagent tool calls"),
            "{:?}",
            state.notice
        );
    }

    #[test]
    fn orchestration_task_position_matches_the_followup_task() {
        let store = BatonStore::memory().unwrap();
        store
            .create_orchestration_run(
                "run-pos",
                "goal",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            )
            .unwrap();
        for (position, id) in [(1, "task-a"), (2, "task-b")] {
            store
                .add_orchestration_task(
                    id,
                    "run-pos",
                    position,
                    id,
                    ProviderId::Codex,
                    "model",
                    "prompt",
                    None,
                    None,
                    None,
                    None,
                    "completed",
                    None,
                    None,
                    "now",
                    Some("now"),
                    None,
                    None,
                    None,
                )
                .unwrap();
        }
        assert_eq!(
            orchestration_task_position(&store, "run-pos", "task-a"),
            Some(1)
        );
        assert_eq!(
            orchestration_task_position(&store, "run-pos", "task-b"),
            Some(2)
        );
        assert_eq!(
            orchestration_task_position(&store, "run-pos", "missing"),
            None
        );
        assert_eq!(
            orchestration_task_position(&store, "missing-run", "task-a"),
            None
        );
    }

    #[test]
    fn queue_command_opens_a_picker_and_sends_the_selected_item() {
        let (_home, store, mut state, sender, mut receiver) = queue_fixture(&["first", "second"]);
        handle_command(&mut state, &store, &sender, "/queue");
        assert!(matches!(
            state.overlay,
            Overlay::QueuePicker {
                selected: 0,
                clear_armed: false
            }
        ));
        let text = buffer_lines(&render_state(&state, 120, 30)).join("\n");
        for value in [
            "queue · 2 waiting",
            "1. first",
            "enter send",
            "e edit",
            "d delete",
        ] {
            assert!(text.contains(value), "{value} missing: {text}");
        }
        handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        handle_key(&mut state, &store, &sender, key(KeyCode::Enter));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("sent queued item 2"),
            "{:?}",
            state.notice
        );
        match receiver.try_recv().expect("the selected item dispatches") {
            EngineCommand::Submit { text, .. } => assert_eq!(text, "second"),
            _ => panic!("expected a submit for the sent item"),
        }
        assert_eq!(state.queued_messages, vec!["first"]);
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["first"]
        );
    }

    #[test]
    fn queue_picker_deletes_and_clears_with_a_second_press() {
        let (_home, store, mut state, sender, _receiver) =
            queue_fixture(&["first", "second", "third"]);
        handle_command(&mut state, &store, &sender, "/queue");
        handle_key(&mut state, &store, &sender, key(KeyCode::Char('d')));
        assert_eq!(state.queued_messages, vec!["second", "third"]);
        assert!(matches!(
            state.overlay,
            Overlay::QueuePicker {
                selected: 0,
                clear_armed: false
            }
        ));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("deleted queued item 1"),
            "{:?}",
            state.notice
        );
        handle_key(&mut state, &store, &sender, key(KeyCode::Char('c')));
        assert!(matches!(
            state.overlay,
            Overlay::QueuePicker {
                clear_armed: true,
                ..
            }
        ));
        assert!(
            state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("press c again"),
            "{:?}",
            state.notice
        );
        handle_key(&mut state, &store, &sender, key(KeyCode::Char('c')));
        assert!(matches!(state.overlay, Overlay::None));
        assert!(state.queued_messages.is_empty());
        assert!(store
            .lock()
            .unwrap()
            .list_queued_messages(&state.thread.id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn queue_picker_moves_the_selected_item_and_hands_edit_to_the_composer() {
        let (_home, store, mut state, sender, _receiver) =
            queue_fixture(&["first", "second", "third"]);
        handle_command(&mut state, &store, &sender, "/queue");
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL),
        );
        assert_eq!(state.queued_messages, vec!["second", "first", "third"]);
        assert!(matches!(
            state.overlay,
            Overlay::QueuePicker { selected: 1, .. }
        ));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .list_queued_messages(&state.thread.id)
                .unwrap(),
            vec!["second", "first", "third"]
        );
        handle_key(
            &mut state,
            &store,
            &sender,
            KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL),
        );
        assert_eq!(state.queued_messages, vec!["first", "second", "third"]);
        assert!(matches!(
            state.overlay,
            Overlay::QueuePicker { selected: 0, .. }
        ));
        handle_key(&mut state, &store, &sender, key(KeyCode::Down));
        handle_key(&mut state, &store, &sender, key(KeyCode::Char('e')));
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.input, "/queue edit 2 ");
    }

    #[test]
    fn roles_picker_shows_user_overrides_and_role_details() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::roles::config_path(home.path()),
            r#"{"roles":{"orchestrator":{"provider":"codex","model":"sample/deepseek-v4.1-flash"},"planner":{"provider":"codex","model":"sample/deepseek-v4.1-flash"},"implementor":{"provider":"codex","model":"sample/deepseek-v4.1-flash"},"reviewer":{"provider":"codex","model":"sample/deepseek-v4.1-flash"}}}"#,
        )
        .unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/roles");
        let screen = buffer_lines(&render_state(&state, 120, 34)).join("\n");
        assert!(screen.contains("roles (4)"), "{screen}");
        assert!(
            screen.contains("orchestrator · codex/sample/deepseek-v4.1-flash · config user"),
            "{screen}"
        );
        assert!(
            screen.contains("implementor · codex/sample/deepseek-v4.1-flash"),
            "{screen}"
        );
        assert!(screen.contains("enter details"), "{screen}");

        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Down),
        );
        handle_key(
            &mut state,
            &store,
            &engine_command_sender,
            key(KeyCode::Enter),
        );
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("implementor · codex/sample/deepseek-v4.1-flash"));
        assert!(matches!(state.overlay, Overlay::RolesPicker { .. }));
    }

    #[test]
    fn roles_command_reports_a_malformed_role_config() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(crate::roles::config_path(home.path()), "not json").unwrap();
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let mut state = test_state(home.path(), &store, Vec::new());
        let (engine_command_sender, _receiver) = tokio::sync::mpsc::unbounded_channel();

        handle_command(&mut state, &store, &engine_command_sender, "/roles");

        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("cannot load roles"));
        assert!(matches!(state.overlay, Overlay::None));
    }
}
