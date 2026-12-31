use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

use crate::mcp::McpScope;
use crate::types::ProviderId;

fn parse_mcp_scope(value: &str) -> Result<McpScope, String> {
    McpScope::parse(value)
        .ok_or_else(|| format!("unknown MCP scope {value}; use read, operate, or admin"))
}

const QUICK_START: &str = "\
Start here:
  baton                              open the interactive workspace
  baton \"fix the failing test\"        start with a prompt
  baton exec \"summarize this repo\"    one non-interactive turn
  baton orchestrate \"split this task\" workers in isolated worktrees
  baton spawn \"fix the failing test\"   one isolated worker in a worktree
  baton roles                        inspect orchestrator and subagent roles
  baton doctor                       check installed harnesses and config

Inside the workspace, type what you want to do, or /help for common paths.";

#[derive(Parser, Clone)]
#[command(
    name = "baton",
    version = crate::version::VERSION,
    about = "One terminal CLI for every coding agent harness. Same thread, any model, native prompt caching.",
    after_help = QUICK_START,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Initial prompt (starts the TUI with this submitted)
    #[arg(value_name = "PROMPT")]
    pub prompt: Option<String>,

    #[command(subcommand)]
    pub command: Option<Commands>,

    #[arg(short = 'C', long, global = true)]
    pub cwd: Option<String>,

    #[arg(short = 't', long, global = true)]
    pub thread: Option<String>,

    #[arg(short = 'p', long, global = true)]
    pub provider: Option<String>,

    #[arg(short = 'm', long, global = true)]
    pub model: Option<String>,

    /// Reasoning effort for exec, new, or interactive threads (low, medium, high, xhigh, max; default clears)
    #[arg(long, global = true, value_name = "LEVEL")]
    pub effort: Option<String>,

    /// Session mode: single or orchestrate
    #[arg(long, global = true, value_name = "MODE")]
    pub mode: Option<String>,

    /// Skip all permission checks (bypass permissions)
    #[arg(long, global = true, alias = "dangerously-skip-permissions")]
    pub yolo: bool,

    /// Auto-accept file edits, ask for shell commands
    #[arg(long, global = true)]
    pub full_auto: bool,

    /// Plan mode (read-only, proposes plans)
    #[arg(long, global = true)]
    pub plan: bool,

    #[arg(long, global = true)]
    pub claude_home: Option<String>,

    #[arg(long, global = true)]
    pub codex_home: Option<String>,

    #[arg(long, global = true)]
    pub cursor_home: Option<String>,

    #[arg(long, global = true)]
    pub grok_home: Option<String>,

    #[arg(long, global = true, default_value_t = 50)]
    pub limit: usize,

    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Internal: act as a trusted child of the process that owns the live host claim
    #[arg(long, global = true, hide = true, value_name = "UUID")]
    pub host_id: Option<String>,
}

#[derive(Subcommand, Clone)]
pub enum Commands {
    /// Run a prompt non-interactively and print the result
    Exec {
        prompt: Vec<String>,
        /// Run this turn on a remote host over SSH (the host needs baton on PATH)
        #[arg(long, value_name = "HOST")]
        ssh: Option<String>,
        /// Emit a JSON result object instead of plain text
        #[arg(long)]
        json: bool,
        /// Emit one JSON event per line, then the final result object
        #[arg(long, conflicts_with = "json")]
        stream_json: bool,
        /// Stop the turn after this many seconds; 0 waits indefinitely
        #[arg(long = "timeout", value_name = "SECONDS", default_value_t = 0)]
        timeout_secs: u64,
        /// Do not run the reviewer after a worker follow-up commit
        #[arg(long = "no-review")]
        no_review: bool,
        /// Do not attach a cross-provider handoff when this turn switches harness
        #[arg(long = "no-handoff")]
        no_handoff: bool,
        /// Print the redacted handoff payload and exit without sending a turn
        #[arg(
            long = "preview-handoff",
            conflicts_with_all = ["json", "stream_json", "no_handoff"]
        )]
        preview_handoff: bool,
        /// Send with the handoff without asking on a terminal
        #[arg(long, short = 'y', conflicts_with = "preview_handoff")]
        yes: bool,
    },
    /// Run one task in an isolated worktree and return the worker thread
    Spawn {
        prompt: Vec<String>,
        /// Run this worker on a remote host over SSH (the host needs baton on PATH)
        #[arg(long, value_name = "HOST")]
        ssh: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Create a linked worktree for a GitHub issue or a Linear issue
    #[command(group(
        clap::ArgGroup::new("task_issue")
            .required(true)
            .args(["number", "linear"])
    ))]
    Task {
        /// Issue number on the origin repository
        number: Option<u64>,
        /// Linear issue identifier, such as ENG-123
        #[arg(long, value_name = "IDENTIFIER")]
        linear: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Update baton to the latest version
    Update,
    /// Open the interactive workspace (default)
    Chat {
        /// Run the interactive workspace on a remote host over SSH
        #[arg(long, value_name = "HOST")]
        ssh: Option<String>,
    },
    /// Claim the local store as the host and idle until stopped
    Serve {
        /// Serve the spawner pipe instead of the local socket
        #[arg(long, conflicts_with = "socket")]
        stdio: bool,
        /// Override the local socket path (default: BATON_HOME/serve.sock)
        #[arg(long, value_name = "PATH")]
        socket: Option<String>,
    },
    /// Run the Chrome native messaging host over stdin/stdout
    NativeHost {
        /// Override the local socket path (default: BATON_HOME/serve.sock)
        #[arg(long, value_name = "PATH")]
        socket: Option<String>,
    },
    /// Connect to a paired host and print its status
    #[command(group(
        clap::ArgGroup::new("mutation")
            .args(["submit", "respond", "answer", "delete_queue"])
            .multiple(true)
    ))]
    Attach {
        /// Pairing URL from the host terminal pair command
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
        /// Thread id for thread status or message mode
        #[arg(long, value_name = "ID")]
        thread: Option<String>,
        /// Read the thread's stored messages instead of host status
        #[arg(long, requires = "thread")]
        messages: bool,
        /// Resume after this message id
        #[arg(long, requires = "thread", default_value_t = 0)]
        after: i64,
        /// Maximum messages per page (1 to 200)
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Keep polling until the thread is idle
        #[arg(long, requires = "thread", conflicts_with = "json")]
        follow: bool,
        /// Submit one prompt to the thread over the socket
        #[arg(long, value_name = "TEXT", requires = "thread")]
        submit: Option<String>,
        /// List pending approvals from the host
        #[arg(
            long,
            conflicts_with_all = ["submit", "messages", "follow", "respond", "after"]
        )]
        approvals: bool,
        /// Answer one pending approval request
        #[arg(
            long,
            value_name = "REQUEST",
            requires = "choice",
            conflicts_with_all = ["submit", "messages", "follow", "approvals", "after"]
        )]
        respond: Option<String>,
        /// Choice id for --respond
        #[arg(long, value_name = "CHOICE", requires = "respond")]
        choice: Option<String>,
        /// List pending questions from the host
        #[arg(
            long,
            conflicts_with_all = [
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "answer",
                "after"
            ]
        )]
        questions: bool,
        /// Answer one pending question request
        #[arg(
            long,
            value_name = "REQUEST",
            requires = "answers",
            conflicts_with_all = [
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "after"
            ]
        )]
        answer: Option<String>,
        /// JSON object mapping prompt ids to a string or array of strings
        #[arg(long, value_name = "JSON", requires = "answer")]
        answers: Option<String>,
        /// List the thread's durable queued follow-ups
        #[arg(
            long,
            requires = "thread",
            conflicts_with_all = [
                "threads",
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "answer",
                "delete_queue",
                "after"
            ]
        )]
        queue: bool,
        /// Delete one queued follow-up by its stable id
        #[arg(
            long,
            value_name = "ID",
            requires = "thread",
            conflicts_with_all = [
                "threads",
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "answer",
                "queue",
                "after"
            ]
        )]
        delete_queue: Option<i64>,
        /// Retry one failed or unverified turn through the host engine
        #[arg(
            long,
            value_name = "TURN",
            requires = "thread",
            conflicts_with_all = [
                "threads",
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "answer",
                "after"
            ]
        )]
        retry: Option<i64>,
        /// List the host's threads and exit
        #[arg(
            long,
            conflicts_with_all = [
                "thread",
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "answer",
                "after"
            ]
        )]
        threads: bool,
        /// Trust the project's baton.json over the socket (needs the trust scope)
        #[arg(
            long,
            value_name = "PATH",
            conflicts_with_all = [
                "thread",
                "threads",
                "retry",
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "answer",
                "queue",
                "delete_queue",
                "after"
            ]
        )]
        trust: Option<String>,
        /// Ask the host to queue a trust request for a person to approve (operate scope)
        #[arg(
            long,
            value_name = "PATH",
            conflicts_with_all = [
                "trust",
                "thread",
                "threads",
                "retry",
                "submit",
                "messages",
                "follow",
                "approvals",
                "respond",
                "questions",
                "answer",
                "queue",
                "delete_queue",
                "after"
            ]
        )]
        request_trust: Option<String>,
        /// Reuse a key so a retried submit or respond returns the original result
        #[arg(long, value_name = "KEY", requires = "mutation")]
        idempotency_key: Option<String>,
    },
    /// Inspect or change host ownership of the local store
    Host {
        #[command(subcommand)]
        command: HostCommand,
    },
    /// List or revoke pairing grants
    Grant {
        #[command(subcommand)]
        command: GrantCommand,
    },
    /// Inspect append-only audit events
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
    /// Serve the local thread store over MCP stdio or HTTP for coding agents
    #[command(group(
        clap::ArgGroup::new("mcp_token")
            .args(["token_file", "token_keychain", "token_registry", "oauth_issuer"])
            .multiple(false)
    ))]
    Mcp {
        /// Listen for MCP HTTP requests on this host:port
        #[arg(long, value_name = "ADDR", requires = "mcp_token")]
        http: Option<String>,
        /// File containing the bearer token (mode 0600)
        #[arg(long, value_name = "PATH", requires = "http")]
        token_file: Option<PathBuf>,
        /// Keychain account containing the bearer token
        #[arg(long, value_name = "ACCOUNT", requires = "http")]
        token_keychain: Option<String>,
        /// JSON registry of named tokens with per-token scopes and project roots (mode 0600)
        #[arg(long, value_name = "PATH", requires = "http", conflicts_with_all = ["scope", "allow_project"])]
        token_registry: Option<PathBuf>,
        /// OAuth authorization server issuer URL; repeat to trust several servers
        #[arg(long, value_name = "URL", action = clap::ArgAction::Append, requires_all = ["http", "oauth_resource"], conflicts_with_all = ["scope", "allow_project"])]
        oauth_issuer: Vec<String>,
        /// Public resource URL this OAuth server represents; required with --oauth-issuer
        #[arg(long, value_name = "URL", requires_all = ["http", "oauth_issuer"])]
        oauth_resource: Option<String>,
        /// Allow a non-loopback HTTP bind on a trusted overlay
        #[arg(long, requires = "http")]
        trusted_overlay: bool,
        /// PEM certificate chain for HTTPS; requires --tls-key
        #[arg(long, value_name = "PATH", requires_all = ["http", "tls_key"], conflicts_with = "trusted_overlay")]
        tls_cert: Option<PathBuf>,
        /// PEM private key for HTTPS; requires --tls-cert
        #[arg(long, value_name = "PATH", requires_all = ["http", "tls_cert"], conflicts_with = "trusted_overlay")]
        tls_key: Option<PathBuf>,
        /// Hide fork and refuse queue clearing
        #[arg(long, conflicts_with = "scope")]
        read_only: bool,
        /// Allow only these MCP tools; repeat for several (default: all)
        #[arg(long = "allow-tool", value_name = "NAME", conflicts_with = "read_only", action = clap::ArgAction::Append)]
        allow_tool: Vec<String>,
        /// Restrict the HTTP token to read, operate, or admin scope; repeat for a higher scope
        #[arg(long = "scope", value_name = "SCOPE", value_parser = parse_mcp_scope, requires = "http", action = clap::ArgAction::Append)]
        scope: Vec<McpScope>,
        /// Allow send, fork, and queue clear only for threads under this directory; repeat for several
        #[arg(long = "allow-project", value_name = "PATH", requires = "http", action = clap::ArgAction::Append)]
        allow_project: Vec<PathBuf>,
        /// Refuse orchestration starts after this many accepted starts per UTC day (1 to 1000)
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=1000))]
        max_starts_per_day: Option<u32>,
    },
    /// Inspect every turn's tool calls, diff, and usage
    Activity {
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    #[command(visible_alias = "list")]
    Threads {
        /// Emit a JSON array
        #[arg(long)]
        json: bool,
        /// Include archived threads
        #[arg(long)]
        all: bool,
    },
    /// List recent projects across all threads
    Projects {
        /// Emit a JSON object
        #[arg(long)]
        json: bool,
        /// Maximum number of projects
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Manage registered projects
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// List threads that need attention across all projects
    Inbox {
        /// Emit a JSON array
        #[arg(long)]
        json: bool,
    },
    /// Print a shell completion script
    Completions {
        /// Shell to generate for
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Start a new thread with a title
    New { title: Vec<String> },
    /// List, add, remove, or clear governed project and global memories
    Memories {
        #[command(subcommand)]
        action: Option<MemoriesCommand>,
        /// Emit JSON
        #[arg(long, global = true)]
        json: bool,
    },
    /// Branch a thread through its latest answered turn into a new thread
    Fork {
        title: Vec<String>,
        /// Use this terminal turn instead of the latest answered turn
        #[arg(long)]
        turn: Option<i64>,
        /// Fork the provider's native session when supported (Codex and OpenCode)
        #[arg(long)]
        native: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Split a goal into worker tasks and run each harness in its own worktree
    Orchestrate {
        /// Goal for the coordinator to split
        goal: Vec<String>,
        /// Maximum number of worker tasks (1-16)
        #[arg(long, default_value_t = 4)]
        max_tasks: usize,
        /// Read a plan JSON file instead of asking the coordinator
        #[arg(long = "plan-file")]
        plan_file: Option<String>,
        /// Use this UUID instead of generating one; an async client mints
        /// the id before the run row exists
        #[arg(
            long = "run-id",
            value_name = "uuid",
            conflicts_with_all = ["list", "run", "archive", "review", "integrate", "open_prs", "plan_only"]
        )]
        run_id: Option<String>,
        /// Print the resolved plan without creating a run or starting workers
        #[arg(long = "plan-only", conflicts_with_all = ["list", "run", "archive", "integrate", "open_prs"])]
        plan_only: bool,
        /// List recent orchestration runs
        #[arg(long, conflicts_with = "run")]
        list: bool,
        /// Include archived runs with --list
        #[arg(long, requires = "list")]
        all: bool,
        /// Show tasks for an orchestration run id
        #[arg(long, conflicts_with = "list")]
        run: Option<String>,
        /// Hide a completed run from the default run lists without deleting it
        #[arg(long, value_name = "run-id", conflicts_with_all = ["list", "run", "integrate", "open_prs"])]
        archive: Option<String>,
        /// Re-run the reviewer over completed worker commits
        #[arg(long, value_name = "run-id", conflicts_with_all = ["list", "run", "archive", "integrate", "open_prs", "plan_only"])]
        review: Option<String>,
        /// Merge completed worker branches into the current repository
        #[arg(long, value_name = "run-id", conflicts_with_all = ["list", "run", "open_prs"])]
        integrate: Option<String>,
        /// Push completed worker branches and open one pull request per worker
        #[arg(long = "open-prs", value_name = "run-id", conflicts_with_all = ["list", "run", "integrate"])]
        open_prs: Option<String>,
        /// Worker number to review, integrate, or ship (repeatable, 1-based; default all eligible)
        #[arg(long = "task", value_name = "N")]
        tasks: Vec<usize>,
        /// Print worker progress lines to stderr
        #[arg(long)]
        progress: bool,
        /// Emit one JSON progress event per line, then the final report
        #[arg(long, conflicts_with_all = ["json", "progress"])]
        stream_json: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// List, clean, or create task folders and orchestration worktrees
    Worktrees {
        #[command(subcommand)]
        command: Option<WorktreesCommand>,
        /// Restore missing checkouts in an existing task folder
        #[arg(long, value_name = "FOLDER", conflicts_with = "clean")]
        restore: Option<PathBuf>,
        /// Remove clean worktrees whose branch is merged into the current branch
        #[arg(long)]
        clean: bool,
        /// Also remove dirty or unmerged worktrees
        #[arg(long, requires = "clean")]
        force: bool,
        /// Only worktrees whose run id starts with this value
        #[arg(long)]
        run: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
        /// Run this worktree command on a remote host over SSH
        #[arg(long, value_name = "HOST")]
        ssh: Option<String>,
    },
    /// Inspect or settle orchestration runs
    Runs {
        #[command(subcommand)]
        command: RunCommand,
    },
    /// Rewind a thread to before a turn
    Rewind {
        thread_id: Option<String>,
        /// Remove this turn and every later turn
        #[arg(long)]
        turn: i64,
        /// Also revert the provider's native history when supported (Codex and OpenCode)
        #[arg(long)]
        native: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Import recent native provider sessions as threads
    Import,
    /// List checkpoints for a thread
    Checkpoints { thread_id: String },
    /// Show a checkpoint diff against the working tree
    Diff {
        thread_id: String,
        turn: Option<i64>,
    },
    /// Restore a checkpoint into the working tree
    Restore {
        thread_id: String,
        turn: i64,
        /// Allow a restore in the main checkout or over uncommitted changes
        #[arg(long)]
        force: bool,
    },
    /// Show token usage and cache hit rates
    Usage {
        thread_id: Option<String>,
        /// Group the totals instead of printing one row per thread
        #[arg(long, value_enum, value_name = "GROUP")]
        by: Option<UsageGroupBy>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Refresh the cached usage pricing index from LiteLLM
    #[command(hide = true)]
    UsagePricingRefresh,
    /// Inspect orchestrator, planner, implementor, and reviewer roles
    Roles {
        /// Emit JSON
        #[arg(long)]
        json: bool,
    },
    /// Show or change a provider billing mode
    Auth {
        provider: Option<String>,
        mode: Option<String>,
    },
    /// Sign in to a provider
    Login { provider: String },
    /// Sign out of a provider
    Logout { provider: String },
    /// Search or install versioned skills from a remote registry
    Skills {
        #[command(subcommand)]
        command: SkillsCommand,
    },
    /// Inspect where each provider's API key comes from, without printing it
    Secret {
        #[command(subcommand)]
        command: SecretCommand,
    },
    /// Inspect or validate the machine policy
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
    /// Set the default provider (used by exec and new threads)
    Default { provider: String },
    /// Open this thread in the provider's native CLI
    Resume {
        /// Fork the native session instead of resuming it in place
        #[arg(long)]
        fork: bool,
        /// Print the command instead of running it
        #[arg(long)]
        print: bool,
        /// Resume even if the thread has an open turn
        #[arg(long)]
        force: bool,
    },
    /// Show thread phase, goal, queue, and usage
    Status {
        thread_id: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Search thread titles and conversation text
    Search {
        query: Vec<String>,
        /// Search every project instead of the current directory
        #[arg(long)]
        all: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// List project files for terminal quick-open
    Files {
        /// Optional path query
        query: Vec<String>,
        /// Include gitignored files in the ranked results
        #[arg(long)]
        ignored: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Open a project file in VISUAL or EDITOR
    Open {
        /// Path relative to the -C directory, or absolute
        path: String,
        /// Print the editor command instead of running it
        #[arg(long)]
        print: bool,
    },
    /// Search project file contents
    Grep {
        /// Search text
        query: Vec<String>,
        /// Match case exactly
        #[arg(long)]
        case_sensitive: bool,
        /// Match whole words only
        #[arg(long)]
        word: bool,
        /// Treat the query as a regular expression
        #[arg(long)]
        regex: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// List durable turn phases for a thread
    Turns {
        thread_id: Option<String>,
        /// Emit a JSON array instead of lines
        #[arg(long)]
        json: bool,
    },
    /// List or clear durable queued follow-ups
    Queue {
        thread_id: Option<String>,
        /// Remove every queued message
        #[arg(long)]
        clear: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Move a thread to another working directory
    Move {
        /// Existing directory to move the thread to
        path: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Check provider binaries, configs, database, and tracked processes
    Doctor {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Measure startup phases so a performance change has a before and after
    Bench {
        /// What to measure; only `startup` exists
        #[arg(default_value = "startup")]
        target: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
        /// Run the measured phases this many times and report every sample
        #[arg(long, default_value_t = 1)]
        repeat: u32,
    },
    /// List provider processes tracked by baton
    Ps {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// List subagent calls recorded for a thread
    Agents {
        /// Every thread, newest first, with the thread title
        #[arg(long)]
        all: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Search the public ACP Registry for an agent
    Registry {
        /// Search text for the id, name, or description
        query: Vec<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
        /// Registry JSON URL (https, or http on localhost)
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// Install a binary registry agent by id and add it as a configured agent
        #[arg(long, value_name = "ID")]
        install: Option<String>,
    },
    /// Manage cron schedules owned by baton serve
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
}

#[derive(Subcommand, Clone)]
pub enum ScheduleCommand {
    /// Add a cron schedule that posts a turn into a thread
    Add {
        /// Cron expression in the host's local time: minute hour day month weekday
        #[arg(long)]
        cron: String,
        /// Prompt to post on each run
        #[arg(long)]
        prompt: String,
        /// Thread id or prefix; defaults to the latest thread in this directory
        #[arg(long)]
        thread: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// List schedules
    List {
        /// Emit a JSON array instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Remove a schedule by id or unique prefix
    Remove {
        id: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Pause a schedule so its due ticks stop firing
    Pause {
        id: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Resume a paused schedule and recompute its next run
    Resume {
        id: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

/// The interactive login command for a provider. Every command starts the
/// harness's own browser sign-in. Antigravity has no CLI login; it answers the
/// ACP `authenticate` request instead.
pub fn login_command(provider: ProviderId) -> Option<Vec<&'static str>> {
    match provider {
        ProviderId::Codex => Some(vec!["codex", "login"]),
        // `--claudeai` pins the subscription page instead of the Console
        // billing page, and stays explicit if the CLI default changes.
        ProviderId::Claude => Some(vec!["claude", "auth", "login", "--claudeai"]),
        ProviderId::Cursor => Some(vec!["cursor-agent", "login"]),
        // Without `--oauth` Grok may pick device-code authentication, which
        // never opens a browser.
        ProviderId::Grok => Some(vec!["grok", "login", "--oauth"]),
        ProviderId::OpenCode => Some(vec!["opencode", "auth", "login"]),
        ProviderId::Antigravity => None,
    }
}

/// The logout command for a provider. Antigravity has no CLI logout; its
/// isolated profile token is removed by `antigravity_profile::logout`.
pub fn logout_command(provider: ProviderId) -> Option<Vec<&'static str>> {
    match provider {
        ProviderId::Codex => Some(vec!["codex", "logout"]),
        ProviderId::Claude => Some(vec!["claude", "auth", "logout"]),
        ProviderId::Cursor => Some(vec!["cursor-agent", "logout"]),
        ProviderId::Grok => Some(vec!["grok", "logout"]),
        ProviderId::OpenCode => Some(vec!["opencode", "auth", "logout"]),
        ProviderId::Antigravity => None,
    }
}

/// The step each harness owns during sign-out. The TUI names this in
/// `/logout`, so a provider picker is never hidden behind a single command.
pub fn logout_note(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::OpenCode => "provider picker",
        ProviderId::Antigravity => "removes the isolated sign-in",
        _ => "clears stored credentials",
    }
}

/// Environment variables a harness reads to suppress its own browser window.
/// Baton removes them for the sign-in child, so a subscription choice always
/// opens the browser the harness documents.
pub fn login_env_removals(provider: ProviderId) -> &'static [&'static str] {
    match provider {
        ProviderId::Cursor => &["NO_OPEN_BROWSER"],
        _ => &[],
    }
}

/// The browser step each harness owns during sign-in. The TUI names this in
/// `/auth` and `/login`, so a subscription choice never hides the handoff.
pub fn login_browser_note(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Codex | ProviderId::Claude | ProviderId::Cursor | ProviderId::Antigravity => {
            "opens browser"
        }
        ProviderId::Grok => "opens browser (loopback)",
        ProviderId::OpenCode => "provider picker, then browser",
    }
}

/// The harnesses with a native MCP login command. `/mcp login` runs only
/// through these harnesses; Antigravity and configured agents have no MCP
/// login even though `/mcp sync` writes Antigravity's config.
pub const MCP_LOGIN_HARNESSES: &str = "Codex, Claude Code, Cursor, Grok, and OpenCode";

/// The harness-owned MCP OAuth login for one server. Codex, Claude Code,
/// Cursor, Grok, and OpenCode each keep the token and refresh it, so Baton
/// never stores a short-lived bearer header. Antigravity's `agy mcp` has no
/// login subcommand.
pub fn mcp_login_command(provider: ProviderId, server: &str) -> Option<Vec<String>> {
    let prefix: &[&str] = match provider {
        ProviderId::Codex => &["codex", "mcp", "login"],
        ProviderId::Claude => &["claude", "mcp", "login"],
        ProviderId::Cursor => &["cursor-agent", "mcp", "login"],
        ProviderId::Grok => &["grok", "mcp", "login"],
        ProviderId::OpenCode => &["opencode", "mcp", "auth"],
        ProviderId::Antigravity => return None,
    };
    let command = prefix
        .iter()
        .map(|part| (*part).to_string())
        .chain(std::iter::once(server.to_string()))
        .collect();
    Some(command)
}

#[derive(Subcommand, Clone)]
pub enum ProjectCommand {
    /// Clone a repository and register it as a project
    Clone {
        /// Repository URL or local path
        url: String,
        /// Destination directory; defaults to the repository name under the current directory
        #[arg(long)]
        path: Option<PathBuf>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Register a directory as a project
    Add {
        /// Directory to register
        path: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Remove a project registration without touching its threads
    Remove {
        /// Project directory or its registered root
        path: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Trust the current setup config of a project
    Trust {
        /// Project directory
        path: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Remove trust from a project
    Untrust {
        /// Project directory or its registered root
        path: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Run the trusted setup commands of a project
    Setup {
        /// Project directory
        path: PathBuf,
        /// Skip the run confirmation
        #[arg(long)]
        yes: bool,
        /// Emit one JSON result object instead of progress lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Clone)]
pub enum GrantCommand {
    /// List grants without their secrets
    List {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Extend a live grant's expiry without rotating its secret
    Renew {
        /// Grant id
        grant_id: String,
        /// Days from now to extend to; a later stored expiry is kept
        #[arg(long, default_value_t = crate::grants::DEFAULT_GRANT_DAYS, value_parser = clap::value_parser!(i64).range(1..=crate::grants::MAX_GRANT_DAYS))]
        days: i64,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Revoke a grant and delete its client secret
    Revoke {
        /// Grant id
        grant_id: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Clone)]
pub enum AuditCommand {
    /// List audit events, newest first
    List {
        /// Maximum rows to print
        #[arg(long, default_value_t = 50, value_name = "N")]
        limit: usize,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Clone)]
pub enum WorktreesCommand {
    /// Create one task folder with a worktree per repository
    Create {
        /// Task folder title
        title: String,
        /// Repository to check out; repeat for each repository
        #[arg(long = "repo", value_name = "PATH", required = true)]
        repo: Vec<PathBuf>,
        /// Branch name for every checkout
        #[arg(long)]
        branch: Option<String>,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Rename the task branch in every checkout of a task folder
    RenameBranch {
        /// Task folder
        folder: PathBuf,
        /// New branch name
        branch: String,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Commit and push every checkout of a task folder that has work
    Ship {
        /// Task folder
        folder: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Open one pull request for every checkout of a task folder
    Pr {
        /// Task folder
        folder: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Clone)]
pub enum PolicyCommand {
    /// Validate one policy file
    Check {
        file: PathBuf,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Show the installed policy and its source
    Show {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Print a policy signed for a machine that points at a remote policy
    Sign {
        file: PathBuf,
        /// Ed25519 private key, a PKCS#8 PEM file from `openssl genpkey`
        #[arg(long)]
        key: PathBuf,
        /// The URL the result will be served from, as in the pointer
        #[arg(long)]
        url: String,
    },
}

#[derive(Subcommand, Clone)]
pub enum RunCommand {
    /// Wait for a running orchestration to leave running status
    Wait {
        /// Run id or an unambiguous prefix
        run_id: String,
        /// Maximum wait in seconds, 1 to 3600
        #[arg(long, default_value_t = 600, value_name = "SECONDS")]
        timeout_seconds: u64,
        /// Emit the settled report as JSON instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Settle a running orchestration with an explicit final status
    Settle {
        /// Run id or an unambiguous prefix
        run_id: String,
        /// Final status to record
        #[arg(long, value_enum, value_name = "STATUS")]
        status: RunStatus,
        /// Also settle a run whose recorded owner process is still alive
        #[arg(long)]
        force: bool,
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Completed,
    Partial,
    Failed,
    Cancelled,
    #[value(name = "needs_review", alias = "needs-review")]
    NeedsReview,
    #[value(name = "needs_input", alias = "needs-input")]
    NeedsInput,
}

impl RunStatus {
    pub fn verdict(self) -> crate::store::RunVerdict {
        match self {
            RunStatus::Completed => crate::store::RunVerdict::Completed,
            RunStatus::Partial => crate::store::RunVerdict::Partial,
            RunStatus::Failed => crate::store::RunVerdict::Failed,
            RunStatus::Cancelled => crate::store::RunVerdict::Cancelled,
            RunStatus::NeedsReview => crate::store::RunVerdict::NeedsReview,
            RunStatus::NeedsInput => crate::store::RunVerdict::NeedsInput,
        }
    }
}

#[derive(Subcommand, Clone)]
pub enum HostCommand {
    /// Replace a live host claim after a terminal confirmation
    Takeover {
        /// Pid named by the current host claim
        #[arg(long)]
        pid: u32,
    },
    /// Start a detached host that owns the store and fires schedules
    Start {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Report the verified host claim
    Status {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Stop the verified host process
    Stop {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Clone)]
pub enum SkillsCommand {
    /// Search the registry index
    Search {
        query: Vec<String>,
        /// Registry index URL; defaults to BATON_SKILLS_REGISTRY_URL
        #[arg(long)]
        url: Option<String>,
        /// Emit a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Install one registry skill into a project or global harness root
    Install {
        name: String,
        /// Registry index URL; defaults to BATON_SKILLS_REGISTRY_URL
        #[arg(long)]
        url: Option<String>,
        /// Harness root: claude or codex
        #[arg(long, default_value = "codex")]
        harness: String,
        /// Install into the current project instead of the global root
        #[arg(long)]
        project: bool,
        /// Replace an existing project copy with the registry version
        #[arg(long)]
        update: bool,
        /// Emit a JSON object
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Clone)]
pub enum SecretCommand {
    /// Report each provider's credential source and presence
    Check {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
    /// Store an MCP server secret in the OS keychain, read from stdin
    Set { name: String },
    /// Remove an MCP server secret from the OS keychain
    Remove { name: String },
    /// List the MCP secret names the registry references and whether each is stored
    List {
        /// Emit a JSON object instead of lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageGroupBy {
    Day,
    Model,
    Provider,
}

#[derive(Subcommand, Clone)]
pub enum MemoriesCommand {
    /// Add a memory; project scope unless --global is set
    Add {
        #[arg(long)]
        global: bool,
        text: Vec<String>,
    },
    /// Remove a memory by id
    Remove { id: i64 },
    /// Clear all project memories, or all global memories with --global --yes
    Clear {
        #[arg(long)]
        global: bool,
        #[arg(long)]
        yes: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_commands_parse_search_and_install() {
        let parsed = Cli::try_parse_from(["baton", "skills", "search", "deploy"]).unwrap();
        assert!(matches!(
            parsed.command,
            Some(Commands::Skills {
                command: SkillsCommand::Search { query, .. }
            }) if query == vec!["deploy"]
        ));
        let parsed = Cli::try_parse_from([
            "baton",
            "skills",
            "install",
            "deploy",
            "--harness",
            "codex",
            "--project",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Some(Commands::Skills {
                command: SkillsCommand::Install {
                    name,
                    harness,
                    project: true,
                    update: false,
                    ..
                }
            }) if name == "deploy" && harness == "codex"
        ));
        let parsed = Cli::try_parse_from([
            "baton",
            "skills",
            "install",
            "deploy",
            "--project",
            "--update",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Some(Commands::Skills {
                command: SkillsCommand::Install { update: true, .. }
            })
        ));
    }

    #[test]
    fn secret_commands_parse_set_remove_and_list() {
        let parsed = Cli::try_parse_from(["baton", "secret", "set", "linear"]).unwrap();
        assert!(matches!(
            parsed.command,
            Some(Commands::Secret {
                command: SecretCommand::Set { name }
            }) if name == "linear"
        ));
        let parsed = Cli::try_parse_from(["baton", "secret", "remove", "linear"]).unwrap();
        assert!(matches!(
            parsed.command,
            Some(Commands::Secret {
                command: SecretCommand::Remove { name }
            }) if name == "linear"
        ));
        let parsed = Cli::try_parse_from(["baton", "secret", "list", "--json"]).unwrap();
        assert!(matches!(
            parsed.command,
            Some(Commands::Secret {
                command: SecretCommand::List { json: true }
            })
        ));
    }

    #[test]
    fn exec_conflicts_json_and_stream_json() {
        let error = match Cli::try_parse_from(["baton", "exec", "--json", "--stream-json", "hi"]) {
            Ok(_) => panic!("the two machine formats cannot mix"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn version_output_names_the_build_commit() {
        let rendered = <Cli as clap::CommandFactory>::command().render_version();
        assert!(rendered.contains(crate::version::COMMIT), "{rendered}");
        assert!(rendered.contains(env!("CARGO_PKG_VERSION")), "{rendered}");
    }

    #[test]
    fn help_includes_a_quick_start() {
        let error = match Cli::try_parse_from(["baton", "--help"]) {
            Ok(_) => panic!("--help should return a display error"),
            Err(error) => error,
        };
        let text = error.to_string();
        assert!(text.contains("Start here:"), "{text}");
        assert!(text.contains("baton orchestrate"), "{text}");
        assert!(text.contains("baton doctor"), "{text}");
    }

    #[test]
    fn orchestrate_stream_json_conflicts_with_json_and_progress() {
        for extra in ["--json", "--progress"] {
            let error = match Cli::try_parse_from([
                "baton",
                "orchestrate",
                "--stream-json",
                extra,
                "do work",
            ]) {
                Ok(_) => panic!("--stream-json cannot mix with {extra}"),
                Err(error) => error,
            };
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        }
    }

    #[test]
    fn orchestrate_accepts_a_run_id_and_refuses_it_with_list() {
        let cli = Cli::try_parse_from([
            "baton",
            "orchestrate",
            "--run-id",
            "0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab",
            "do",
            "work",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Orchestrate { run_id, goal, .. }) => {
                assert_eq!(
                    run_id.as_deref(),
                    Some("0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab")
                );
                assert_eq!(goal, vec!["do", "work"]);
            }
            _ => panic!("expected orchestrate"),
        }
        let error = match Cli::try_parse_from([
            "baton",
            "orchestrate",
            "--run-id",
            "0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab",
            "--list",
        ]) {
            Ok(_) => panic!("--run-id cannot mix with --list"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn host_lifecycle_commands_parse_json() {
        for (args, expected) in [
            (vec!["baton", "host", "start", "--json"], "start"),
            (vec!["baton", "host", "status", "--json"], "status"),
            (vec!["baton", "host", "stop", "--json"], "stop"),
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            match cli.command {
                Some(Commands::Host { command }) => match (expected, command) {
                    ("start", HostCommand::Start { json: true })
                    | ("status", HostCommand::Status { json: true })
                    | ("stop", HostCommand::Stop { json: true }) => {}
                    (_, _) => panic!("unexpected host command"),
                },
                _ => panic!("expected host command"),
            }
        }
    }

    #[test]
    fn mcp_accepts_a_daily_start_budget() {
        let cli = Cli::try_parse_from(["baton", "mcp", "--max-starts-per-day", "5"]).unwrap();
        match cli.command {
            Some(Commands::Mcp {
                max_starts_per_day: Some(5),
                ..
            }) => {}
            _ => panic!("expected the MCP start budget"),
        }
        assert!(Cli::try_parse_from(["baton", "mcp", "--max-starts-per-day", "0"]).is_err());
    }

    #[test]
    fn mcp_scopes_require_http_and_parse() {
        let cli = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-file",
            "token",
            "--scope",
            "read",
            "--scope",
            "admin",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Mcp { scope, .. }) => {
                assert_eq!(scope, vec![McpScope::Read, McpScope::Admin]);
            }
            _ => panic!("expected MCP scopes"),
        }
        assert!(Cli::try_parse_from(["baton", "mcp", "--scope", "read"]).is_err());
        assert!(Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-file",
            "token",
            "--scope",
            "root",
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "baton",
            "mcp",
            "--read-only",
            "--http",
            "127.0.0.1:0",
            "--token-file",
            "token",
            "--scope",
            "read",
        ])
        .is_err());
    }

    #[test]
    fn mcp_oauth_requires_a_resource_and_excludes_static_tokens() {
        let cli = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--oauth-issuer",
            "https://auth.example.com",
            "--oauth-issuer",
            "https://login.example.net",
            "--oauth-resource",
            "https://baton.example.com/mcp",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Mcp {
                oauth_issuer: issuers,
                oauth_resource: Some(resource),
                ..
            }) => {
                assert_eq!(
                    issuers,
                    [
                        "https://auth.example.com".to_string(),
                        "https://login.example.net".to_string()
                    ]
                );
                assert_eq!(resource, "https://baton.example.com/mcp");
            }
            _ => panic!("expected the OAuth settings"),
        }
        assert!(Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--oauth-issuer",
            "https://auth.example.com",
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--oauth-issuer",
            "https://auth.example.com",
            "--oauth-resource",
            "https://baton.example.com/mcp",
            "--token-file",
            "token",
        ])
        .is_err());
    }

    #[test]
    fn mcp_token_registry_is_http_only_and_excludes_single_token_settings() {
        let cli = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-registry",
            "tokens.json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Mcp {
                token_registry: Some(path),
                ..
            }) => assert_eq!(path, PathBuf::from("tokens.json")),
            _ => panic!("expected the MCP token registry"),
        }
        assert!(Cli::try_parse_from(["baton", "mcp", "--token-registry", "tokens.json",]).is_err());
        for extra in [
            vec!["--token-file", "token"],
            vec!["--scope", "read"],
            vec!["--allow-project", "/tmp"],
        ] {
            let mut args = vec![
                "baton",
                "mcp",
                "--http",
                "127.0.0.1:0",
                "--token-registry",
                "tokens.json",
            ];
            args.extend(extra);
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn mcp_keychain_token_requires_http_and_parses() {
        let cli = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-keychain",
            "baton-mcp",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Mcp {
                token_keychain: Some(account),
                ..
            }) => assert_eq!(account, "baton-mcp"),
            _ => panic!("expected a keychain token"),
        }
        assert!(Cli::try_parse_from(["baton", "mcp", "--http", "127.0.0.1:0"]).is_err());
        assert!(Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-file",
            "token",
            "--token-keychain",
            "baton-mcp",
        ])
        .is_err());
    }

    #[test]
    fn mcp_allow_project_requires_http_and_parses() {
        let cli = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-file",
            "token",
            "--allow-project",
            "/tmp",
            "--allow-project",
            "/var",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Mcp { allow_project, .. }) => {
                assert_eq!(
                    allow_project,
                    vec![PathBuf::from("/tmp"), PathBuf::from("/var")]
                );
            }
            _ => panic!("expected MCP project allowlist"),
        }
        assert!(Cli::try_parse_from(["baton", "mcp", "--allow-project", "/tmp"]).is_err());
    }

    #[test]
    fn task_commands_parse_a_number_or_a_linear_identifier() {
        let cli = Cli::try_parse_from(["baton", "task", "12"]).unwrap();
        match cli.command {
            Some(Commands::Task {
                number: Some(12),
                linear: None,
                json: false,
            }) => {}
            _ => panic!("expected task 12"),
        }
        let cli = Cli::try_parse_from(["baton", "task", "--linear", "ENG-123", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Task {
                number: None,
                linear: Some(identifier),
                json: true,
            }) => assert_eq!(identifier, "ENG-123"),
            _ => panic!("expected a Linear task"),
        }
        assert!(Cli::try_parse_from(["baton", "task"]).is_err());
        assert!(Cli::try_parse_from(["baton", "task", "12", "--linear", "ENG-123"]).is_err());
    }

    #[test]
    fn spawn_accepts_a_task() {
        let cli = Cli::try_parse_from(["baton", "spawn", "fix", "the", "test"]).unwrap();
        match cli.command {
            Some(Commands::Spawn { prompt, json, ssh }) => {
                assert_eq!(prompt, vec!["fix", "the", "test"]);
                assert!(!json);
                assert!(ssh.is_none());
            }
            _ => panic!("expected the spawn command"),
        }
    }

    #[test]
    fn registry_accepts_query_json_limit_and_url() {
        let cli = Cli::try_parse_from([
            "baton",
            "registry",
            "alpha",
            "beta",
            "--json",
            "--limit",
            "5",
            "--url",
            "https://example.com/registry.json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Registry {
                query,
                json,
                url,
                install,
            }) => {
                assert_eq!(query, vec!["alpha", "beta"]);
                assert!(json);
                assert_eq!(cli.limit, 5);
                assert_eq!(url.as_deref(), Some("https://example.com/registry.json"));
                assert_eq!(install, None);
            }
            _ => panic!("expected the registry command"),
        }
        let cli = Cli::try_parse_from(["baton", "registry", "--install", "amp-acp"]).unwrap();
        match cli.command {
            Some(Commands::Registry { install, .. }) => {
                assert_eq!(install.as_deref(), Some("amp-acp"));
            }
            _ => panic!("expected the registry install command"),
        }
    }

    #[test]
    fn login_commands_start_each_harness_browser_flow() {
        assert_eq!(
            login_command(ProviderId::Codex),
            Some(vec!["codex", "login"])
        );
        assert_eq!(
            login_command(ProviderId::Claude),
            Some(vec!["claude", "auth", "login", "--claudeai"])
        );
        assert_eq!(
            login_command(ProviderId::Cursor),
            Some(vec!["cursor-agent", "login"])
        );
        assert_eq!(
            login_command(ProviderId::Grok),
            Some(vec!["grok", "login", "--oauth"])
        );
        assert_eq!(
            login_command(ProviderId::OpenCode),
            Some(vec!["opencode", "auth", "login"])
        );
        assert_eq!(login_command(ProviderId::Antigravity), None);
        for provider in ProviderId::all() {
            let note = login_browser_note(*provider);
            assert!(note.contains("browser"), "{provider}: {note}");
        }
        assert_eq!(
            login_browser_note(ProviderId::OpenCode),
            "provider picker, then browser"
        );
        assert_eq!(login_env_removals(ProviderId::Cursor), ["NO_OPEN_BROWSER"]);
        for provider in ProviderId::all() {
            if *provider != ProviderId::Cursor {
                assert!(
                    login_env_removals(*provider).is_empty(),
                    "{provider} must keep its environment"
                );
            }
        }
    }

    #[test]
    fn mcp_login_commands_follow_the_synced_harnesses() {
        assert_eq!(
            mcp_login_command(ProviderId::Codex, "remote"),
            Some(
                ["codex", "mcp", "login", "remote"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(
            mcp_login_command(ProviderId::Claude, "remote"),
            Some(
                ["claude", "mcp", "login", "remote"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(
            mcp_login_command(ProviderId::OpenCode, "remote"),
            Some(
                ["opencode", "mcp", "auth", "remote"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(
            mcp_login_command(ProviderId::Cursor, "remote"),
            Some(
                ["cursor-agent", "mcp", "login", "remote"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(
            mcp_login_command(ProviderId::Grok, "remote"),
            Some(
                ["grok", "mcp", "login", "remote"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(mcp_login_command(ProviderId::Antigravity, "remote"), None);
        assert_eq!(
            MCP_LOGIN_HARNESSES,
            "Codex, Claude Code, Cursor, Grok, and OpenCode"
        );
        for provider in ProviderId::all() {
            let synced = matches!(
                provider,
                ProviderId::Codex
                    | ProviderId::Claude
                    | ProviderId::Cursor
                    | ProviderId::Grok
                    | ProviderId::OpenCode
            );
            assert_eq!(
                mcp_login_command(*provider, "remote").is_some(),
                synced,
                "{provider} login support must follow /mcp sync"
            );
        }
    }

    #[test]
    fn logout_commands_clear_each_harness_session() {
        assert_eq!(
            logout_command(ProviderId::Codex),
            Some(vec!["codex", "logout"])
        );
        assert_eq!(
            logout_command(ProviderId::Claude),
            Some(vec!["claude", "auth", "logout"])
        );
        assert_eq!(
            logout_command(ProviderId::Cursor),
            Some(vec!["cursor-agent", "logout"])
        );
        assert_eq!(
            logout_command(ProviderId::Grok),
            Some(vec!["grok", "logout"])
        );
        assert_eq!(
            logout_command(ProviderId::OpenCode),
            Some(vec!["opencode", "auth", "logout"])
        );
        assert_eq!(logout_command(ProviderId::Antigravity), None);
        assert_eq!(logout_note(ProviderId::OpenCode), "provider picker");
        assert_eq!(
            logout_note(ProviderId::Antigravity),
            "removes the isolated sign-in"
        );
        for provider in ProviderId::all() {
            if *provider != ProviderId::OpenCode && *provider != ProviderId::Antigravity {
                assert_eq!(logout_note(*provider), "clears stored credentials");
            }
        }
    }

    #[test]
    fn logout_accepts_a_provider() {
        let cli = Cli::try_parse_from(["baton", "logout", "codex"]).unwrap();
        match cli.command {
            Some(Commands::Logout { provider }) => assert_eq!(provider, "codex"),
            _ => panic!("expected logout"),
        }
    }

    #[test]
    fn activity_uses_the_global_thread_and_json_flags() {
        let cli = Cli::try_parse_from(["baton", "-t", "thread-1", "activity", "--json"]).unwrap();
        assert_eq!(cli.thread.as_deref(), Some("thread-1"));
        match cli.command {
            Some(Commands::Activity { json: true }) => {}
            _ => panic!("expected activity"),
        }
    }

    #[test]
    fn files_accepts_query_ignored_and_json() {
        let cli = Cli::try_parse_from(["baton", "files", "parser", "--ignored", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Files {
                query,
                ignored: true,
                json: true,
            }) => assert_eq!(query, vec!["parser"]),
            _ => panic!("expected files"),
        }
    }

    #[test]
    fn grep_accepts_flags_and_json() {
        let cli = Cli::try_parse_from([
            "baton",
            "grep",
            "alpha",
            "--case-sensitive",
            "--word",
            "--regex",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Grep {
                query,
                case_sensitive: true,
                word: true,
                regex: true,
                json: true,
            }) => assert_eq!(query, vec!["alpha"]),
            _ => panic!("expected grep"),
        }
    }

    #[test]
    fn open_accepts_path_and_print() {
        let cli = Cli::try_parse_from(["baton", "open", "src/main.rs", "--print"]).unwrap();
        match cli.command {
            Some(Commands::Open { path, print: true }) => {
                assert_eq!(path, "src/main.rs");
            }
            _ => panic!("expected open"),
        }
    }

    #[test]
    fn inbox_accepts_json() {
        let cli = Cli::try_parse_from(["baton", "inbox", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Inbox { json: true }) => {}
            _ => panic!("expected inbox"),
        }
    }

    #[test]
    fn completions_accept_every_supported_shell() {
        use clap::CommandFactory;

        for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
            let cli = Cli::try_parse_from(["baton", "completions", shell]).unwrap();
            assert!(
                matches!(cli.command, Some(Commands::Completions { .. })),
                "expected completions for {shell}"
            );
        }
        let mut command = Cli::command();
        let mut output = Vec::new();
        clap_complete::generate(
            clap_complete::Shell::Bash,
            &mut command,
            "baton",
            &mut output,
        );
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("baton"), "completion script is not empty");
    }

    #[test]
    fn memories_use_the_global_cwd_and_json_flag() {
        let cli =
            Cli::try_parse_from(["baton", "-C", "/tmp/project", "memories", "--json"]).unwrap();
        assert_eq!(cli.cwd.as_deref(), Some("/tmp/project"));
        match cli.command {
            Some(Commands::Memories {
                action: None,
                json: true,
            }) => {}
            _ => panic!("expected memories list"),
        }
        let cli = Cli::try_parse_from([
            "baton", "memories", "add", "--global", "Use", "tabs", "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Memories {
                action: Some(MemoriesCommand::Add { global: true, text }),
                json: true,
            }) => {
                assert_eq!(text, vec!["Use", "tabs"]);
            }
            _ => panic!("expected memories add"),
        }
    }

    #[test]
    fn chat_accepts_a_prompt_after_the_separator() {
        let cli = Cli::try_parse_from(["baton", "--", "-hello"]).unwrap();
        assert_eq!(cli.prompt.as_deref(), Some("-hello"));
        assert!(cli.command.is_none());
    }

    #[test]
    fn chat_accepts_ssh() {
        let cli = Cli::try_parse_from(["baton", "chat", "--ssh", "build-host"]).unwrap();
        match cli.command {
            Some(Commands::Chat { ssh }) => assert_eq!(ssh.as_deref(), Some("build-host")),
            _ => panic!("expected the chat command"),
        }
    }

    #[test]
    fn worktrees_accepts_ssh() {
        let cli =
            Cli::try_parse_from(["baton", "worktrees", "--ssh", "build-host", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Worktrees { ssh, json, .. }) => {
                assert_eq!(ssh.as_deref(), Some("build-host"));
                assert!(json);
            }
            _ => panic!("expected the worktrees command"),
        }
    }

    #[test]
    fn exec_accepts_ssh() {
        let cli = Cli::try_parse_from(["baton", "exec", "--ssh", "build-host", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { ssh, prompt, .. }) => {
                assert_eq!(ssh.as_deref(), Some("build-host"));
                assert_eq!(prompt, vec!["hi".to_string()]);
            }
            _ => panic!("expected the exec command"),
        }
    }

    #[test]
    fn exec_accepts_a_prompt_after_the_separator() {
        let cli = Cli::try_parse_from(["baton", "exec", "--", "-hello"]).unwrap();
        match cli.command {
            Some(Commands::Exec { prompt, .. }) => {
                assert_eq!(prompt, vec!["-hello".to_string()]);
            }
            _ => panic!("expected the exec command"),
        }
    }

    #[test]
    fn spawn_accepts_ssh() {
        let cli =
            Cli::try_parse_from(["baton", "spawn", "--ssh", "build-host", "--json", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Spawn { ssh, json, prompt }) => {
                assert_eq!(ssh.as_deref(), Some("build-host"));
                assert!(json);
                assert_eq!(prompt, vec!["hi".to_string()]);
            }
            _ => panic!("expected the spawn command"),
        }
    }

    #[test]
    fn exec_accepts_no_review() {
        let cli = Cli::try_parse_from(["baton", "exec", "--no-review", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { no_review, .. }) => assert!(no_review),
            _ => panic!("expected the exec command"),
        }
    }

    #[test]
    fn exec_accepts_preview_handoff() {
        let cli = Cli::try_parse_from(["baton", "exec", "--preview-handoff", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec {
                preview_handoff, ..
            }) => assert!(preview_handoff),
            _ => panic!("expected the exec command"),
        }
        assert!(
            Cli::try_parse_from(["baton", "exec", "--preview-handoff", "--no-handoff", "hi",])
                .is_err()
        );
    }

    #[test]
    fn exec_accepts_yes() {
        let cli = Cli::try_parse_from(["baton", "exec", "--yes", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { yes, .. }) => assert!(yes),
            _ => panic!("expected the exec command"),
        }
        assert!(
            Cli::try_parse_from(["baton", "exec", "--yes", "--preview-handoff", "hi"]).is_err()
        );
    }

    #[test]
    fn exec_accepts_no_handoff() {
        let cli = Cli::try_parse_from(["baton", "exec", "--no-handoff", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { no_handoff, .. }) => assert!(no_handoff),
            _ => panic!("expected the exec command"),
        }
        let cli = Cli::try_parse_from(["baton", "exec", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { no_handoff, .. }) => assert!(!no_handoff),
            _ => panic!("expected the exec command"),
        }
    }

    #[test]
    fn exec_accepts_stream_json_alone() {
        let cli = Cli::try_parse_from(["baton", "exec", "--stream-json", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec {
                json, stream_json, ..
            }) => {
                assert!(stream_json);
                assert!(!json);
            }
            _ => panic!("expected the exec command"),
        }
    }

    #[test]
    fn exec_timeout_defaults_to_waiting_and_accepts_a_limit() {
        let cli = Cli::try_parse_from(["baton", "exec", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { timeout_secs, .. }) => assert_eq!(timeout_secs, 0),
            _ => panic!("expected the exec command"),
        }
        let cli = Cli::try_parse_from(["baton", "exec", "--timeout", "900", "hi"]).unwrap();
        match cli.command {
            Some(Commands::Exec { timeout_secs, .. }) => assert_eq!(timeout_secs, 900),
            _ => panic!("expected the exec command"),
        }
    }

    #[test]
    fn grant_list_renew_and_revoke_parse() {
        let cli = Cli::try_parse_from(["baton", "grant", "list", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Grant {
                command: GrantCommand::List { json: true },
            }) => {}
            _ => panic!("expected grant list"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "grant",
            "revoke",
            "00000000-0000-4000-8000-000000000000",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Grant {
                command:
                    GrantCommand::Revoke {
                        grant_id,
                        json: true,
                    },
            }) => assert_eq!(grant_id, "00000000-0000-4000-8000-000000000000"),
            _ => panic!("expected grant revoke"),
        }
        let cli = Cli::try_parse_from(["baton", "grant", "renew", "grant-id"]).unwrap();
        match cli.command {
            Some(Commands::Grant {
                command:
                    GrantCommand::Renew {
                        grant_id,
                        days: crate::grants::DEFAULT_GRANT_DAYS,
                        json: false,
                    },
            }) => assert_eq!(grant_id, "grant-id"),
            _ => panic!("expected grant renew with the default window"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "grant",
            "renew",
            "00000000-0000-4000-8000-000000000000",
            "--days",
            "7",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Grant {
                command:
                    GrantCommand::Renew {
                        grant_id,
                        days: 7,
                        json: true,
                    },
            }) => assert_eq!(grant_id, "00000000-0000-4000-8000-000000000000"),
            _ => panic!("expected grant renew"),
        }
        for days in ["0", "366"] {
            let parsed =
                Cli::try_parse_from(["baton", "grant", "renew", "grant-id", "--days", days]);
            assert!(parsed.is_err(), "--days {days} must be refused");
        }
    }

    #[test]
    fn audit_list_parses_a_limit_and_json() {
        let cli =
            Cli::try_parse_from(["baton", "audit", "list", "--limit", "25", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Audit {
                command:
                    AuditCommand::List {
                        limit: 25,
                        json: true,
                    },
            }) => {}
            _ => panic!("expected audit list"),
        }
    }

    #[test]
    fn mcp_http_requires_a_token_file() {
        let cli = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:8787",
            "--token-file",
            "/tmp/baton-mcp-token",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Mcp {
                http: Some(addr),
                token_file: Some(path),
                trusted_overlay: false,
                read_only: false,
                allow_tool,
                ..
            }) => {
                assert_eq!(addr, "127.0.0.1:8787");
                assert_eq!(path, PathBuf::from("/tmp/baton-mcp-token"));
                assert!(allow_tool.is_empty());
            }
            _ => panic!("expected MCP HTTP"),
        }
        let missing = Cli::try_parse_from(["baton", "mcp", "--http", "127.0.0.1:8787"]);
        assert!(missing.is_err(), "--http needs --token-file");
        let overlay_without_http = Cli::try_parse_from(["baton", "mcp", "--trusted-overlay"]);
        assert!(
            overlay_without_http.is_err(),
            "--trusted-overlay needs --http"
        );
        let read_only = Cli::try_parse_from(["baton", "mcp", "--read-only"]).unwrap();
        match read_only.command {
            Some(Commands::Mcp {
                http: None,
                token_file: None,
                trusted_overlay: false,
                read_only: true,
                ..
            }) => {}
            _ => panic!("expected read-only MCP stdio"),
        }
        let allow = Cli::try_parse_from([
            "baton",
            "mcp",
            "--allow-tool",
            "baton_status",
            "--allow-tool",
            "baton_turns",
        ])
        .unwrap();
        match allow.command {
            Some(Commands::Mcp {
                allow_tool,
                read_only: false,
                ..
            }) => assert_eq!(allow_tool, vec!["baton_status", "baton_turns"]),
            _ => panic!("expected an MCP tool allowlist"),
        }
        let conflict = Cli::try_parse_from([
            "baton",
            "mcp",
            "--read-only",
            "--allow-tool",
            "baton_status",
        ]);
        assert!(
            conflict.is_err(),
            "--read-only and --allow-tool must not be combined"
        );
        let tls = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:8787",
            "--token-file",
            "/tmp/baton-mcp-token",
            "--tls-cert",
            "/tmp/baton-cert.pem",
            "--tls-key",
            "/tmp/baton-key.pem",
        ])
        .unwrap();
        match tls.command {
            Some(Commands::Mcp {
                tls_cert: Some(cert),
                tls_key: Some(key),
                ..
            }) => {
                assert_eq!(cert, PathBuf::from("/tmp/baton-cert.pem"));
                assert_eq!(key, PathBuf::from("/tmp/baton-key.pem"));
            }
            _ => panic!("expected HTTPS MCP"),
        }
        let missing_key = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:8787",
            "--token-file",
            "/tmp/baton-mcp-token",
            "--tls-cert",
            "/tmp/baton-cert.pem",
        ]);
        assert!(missing_key.is_err(), "--tls-cert needs --tls-key");
        let overlay_conflict = Cli::try_parse_from([
            "baton",
            "mcp",
            "--http",
            "0.0.0.0:8787",
            "--token-file",
            "/tmp/baton-mcp-token",
            "--trusted-overlay",
            "--tls-cert",
            "/tmp/baton-cert.pem",
            "--tls-key",
            "/tmp/baton-key.pem",
        ]);
        assert!(
            overlay_conflict.is_err(),
            "--trusted-overlay and TLS must not be combined"
        );
    }

    #[test]
    fn serve_selects_one_transport() {
        let cli = Cli::try_parse_from(["baton", "serve", "--stdio"]).unwrap();
        match cli.command {
            Some(Commands::Serve {
                stdio: true,
                socket: None,
            }) => {}
            _ => panic!("expected stdio serve"),
        }
        let cli = Cli::try_parse_from(["baton", "serve", "--socket", "/tmp/host.sock"]).unwrap();
        match cli.command {
            Some(Commands::Serve {
                stdio: false,
                socket: Some(path),
            }) => assert_eq!(path, "/tmp/host.sock"),
            _ => panic!("expected socket serve"),
        }
        let error = match Cli::try_parse_from([
            "baton",
            "serve",
            "--stdio",
            "--socket",
            "/tmp/host.sock",
        ]) {
            Ok(_) => panic!("the two transports cannot mix"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn attach_accepts_a_pairing_url_and_json() {
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                url: Some(url),
                json: true,
                thread: None,
                threads: false,
                trust: None,
                request_trust: None,
                retry: None,
                messages: false,
                after: 0,
                limit: 50,
                follow: false,
                submit: None,
                approvals: false,
                respond: None,
                choice: None,
                questions: false,
                answer: None,
                answers: None,
                queue: false,
                delete_queue: None,
                idempotency_key: None,
            }) => assert!(url.starts_with("baton://local#")),
            _ => panic!("expected attach"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--trust",
            "/tmp/project",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                trust: Some(project),
                ..
            }) => assert_eq!(project, "/tmp/project"),
            _ => panic!("expected a trust request"),
        }
        let conflict = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--trust",
            "/tmp/project",
            "--thread",
            "thread",
            "--messages",
        ]);
        assert!(conflict.is_err(), "--trust cannot combine with a read mode");
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--request-trust",
            "/tmp/project",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                request_trust: Some(project),
                ..
            }) => assert_eq!(project, "/tmp/project"),
            _ => panic!("expected a trust request"),
        }
        let conflict = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--request-trust",
            "/tmp/project",
            "--trust",
            "/tmp/project",
        ]);
        assert!(
            conflict.is_err(),
            "--request-trust cannot combine with --trust"
        );

        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--thread",
            "thread",
            "--messages",
            "--after",
            "7",
            "--limit",
            "1",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                thread: Some(thread),
                messages: true,
                after: 7,
                limit: 1,
                follow: false,
                ..
            }) => assert_eq!(thread, "thread"),
            _ => panic!("expected a message page"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--thread",
            "thread",
            "--submit",
            "remote hello",
            "--idempotency-key",
            "remote-1",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                thread: Some(thread),
                submit: Some(text),
                idempotency_key: Some(key),
                ..
            }) => {
                assert_eq!(thread, "thread");
                assert_eq!(text, "remote hello");
                assert_eq!(key, "remote-1");
            }
            _ => panic!("expected a submit"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--approvals",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                approvals: true,
                respond: None,
                ..
            }) => {}
            _ => panic!("expected approvals"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--respond",
            "req-1",
            "--choice",
            "accept",
            "--idempotency-key",
            "answer-1",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                respond: Some(request),
                choice: Some(choice),
                idempotency_key: Some(key),
                ..
            }) => {
                assert_eq!(request, "req-1");
                assert_eq!(choice, "accept");
                assert_eq!(key, "answer-1");
            }
            _ => panic!("expected a respond"),
        }
        let missing_choice = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--respond",
            "req-1",
        ]);
        assert!(missing_choice.is_err(), "--respond needs --choice");
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--questions",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                questions: true,
                answer: None,
                ..
            }) => {}
            _ => panic!("expected questions"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--answer",
            "question-1",
            "--answers",
            r#"{"features":["CI"]}"#,
            "--idempotency-key",
            "question-key",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                answer: Some(request),
                answers: Some(answers),
                idempotency_key: Some(key),
                ..
            }) => {
                assert_eq!(request, "question-1");
                assert_eq!(answers, r#"{"features":["CI"]}"#);
                assert_eq!(key, "question-key");
            }
            _ => panic!("expected an answer"),
        }
        let missing_answers = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--answer",
            "question-1",
        ]);
        assert!(missing_answers.is_err(), "--answer needs --answers");
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--thread",
            "thread",
            "--queue",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                queue: true,
                delete_queue: None,
                thread: Some(thread),
                ..
            }) => assert_eq!(thread, "thread"),
            _ => panic!("expected a queue listing"),
        }
        let cli = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--thread",
            "thread",
            "--delete-queue",
            "7",
            "--idempotency-key",
            "queue-key",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Attach {
                queue: false,
                delete_queue: Some(queue_id),
                idempotency_key: Some(key),
                ..
            }) => {
                assert_eq!(queue_id, 7);
                assert_eq!(key, "queue-key");
            }
            _ => panic!("expected a queue delete"),
        }
        assert!(
            Cli::try_parse_from([
                "baton",
                "attach",
                "--url",
                "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
                "--queue",
            ])
            .is_err(),
            "--queue needs --thread"
        );
        assert!(
            Cli::try_parse_from([
                "baton",
                "attach",
                "--url",
                "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
                "--thread",
                "thread",
                "--queue",
                "--delete-queue",
                "7",
            ])
            .is_err(),
            "a queue listing and delete cannot mix"
        );
        let key_without_mutation = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--thread",
            "thread",
            "--idempotency-key",
            "remote-1",
        ]);
        assert!(
            key_without_mutation.is_err(),
            "--idempotency-key needs --submit or --respond"
        );
        let conflict = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--thread",
            "thread",
            "--follow",
            "--json",
        ]);
        assert!(conflict.is_err(), "--follow and --json cannot mix");
        let missing_thread = Cli::try_parse_from([
            "baton",
            "attach",
            "--url",
            "baton://local#grant=00000000-0000-4000-8000-000000000000&secret=secret",
            "--messages",
        ]);
        assert!(missing_thread.is_err(), "--messages needs --thread");
    }

    #[test]
    fn runs_settle_accepts_a_status_and_force() {
        let cli = Cli::try_parse_from([
            "baton",
            "runs",
            "settle",
            "3f9c1a2b",
            "--status",
            "needs-review",
            "--force",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Runs {
                command:
                    RunCommand::Settle {
                        run_id,
                        status: RunStatus::NeedsReview,
                        force: true,
                        json: true,
                    },
            }) => assert_eq!(run_id, "3f9c1a2b"),
            _ => panic!("expected runs settle"),
        }
    }

    #[test]
    fn runs_settle_accepts_snake_case_status_names() {
        for (name, status) in [
            ("completed", RunStatus::Completed),
            ("partial", RunStatus::Partial),
            ("failed", RunStatus::Failed),
            ("cancelled", RunStatus::Cancelled),
            ("needs_review", RunStatus::NeedsReview),
            ("needs_input", RunStatus::NeedsInput),
        ] {
            let cli =
                Cli::try_parse_from(["baton", "runs", "settle", "run", "--status", name]).unwrap();
            match cli.command {
                Some(Commands::Runs {
                    command: RunCommand::Settle { status: parsed, .. },
                }) => assert_eq!(parsed, status, "{name}"),
                _ => panic!("expected runs settle"),
            }
        }
    }

    #[test]
    fn runs_settle_rejects_an_unknown_status() {
        let error =
            match Cli::try_parse_from(["baton", "runs", "settle", "run", "--status", "done"]) {
                Ok(_) => panic!("unknown statuses are refused"),
                Err(error) => error,
            };
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
        let error = match Cli::try_parse_from(["baton", "runs", "settle", "run"]) {
            Ok(_) => panic!("a status is required"),
            Err(error) => error,
        };
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn roles_accepts_json() {
        let cli = Cli::try_parse_from(["baton", "roles", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Roles { json: true }) => {}
            _ => panic!("expected roles --json"),
        }
    }

    #[test]
    fn worktrees_create_parses_repositories_branch_and_json() {
        let cli = Cli::try_parse_from([
            "baton",
            "worktrees",
            "create",
            "Cross repo",
            "--repo",
            "../api",
            "--repo",
            "../web",
            "--branch",
            "task/x",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Worktrees {
                command:
                    Some(WorktreesCommand::Create {
                        title,
                        repo,
                        branch,
                        json: true,
                    }),
                ..
            }) => {
                assert_eq!(title, "Cross repo");
                assert_eq!(repo, vec![PathBuf::from("../api"), PathBuf::from("../web")]);
                assert_eq!(branch.as_deref(), Some("task/x"));
            }
            _ => panic!("expected worktrees create"),
        }
    }

    #[test]
    fn worktrees_rename_branch_parses() {
        let cli = Cli::try_parse_from([
            "baton",
            "worktrees",
            "rename-branch",
            "/tmp/task",
            "feat/new",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Worktrees {
                command:
                    Some(WorktreesCommand::RenameBranch {
                        folder,
                        branch,
                        json: true,
                    }),
                ..
            }) => {
                assert_eq!(folder, PathBuf::from("/tmp/task"));
                assert_eq!(branch, "feat/new");
            }
            _ => panic!("expected worktrees rename-branch"),
        }
    }

    #[test]
    fn worktrees_ship_parses() {
        let cli =
            Cli::try_parse_from(["baton", "worktrees", "ship", "/tmp/task", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Worktrees {
                command: Some(WorktreesCommand::Ship { folder, json: true }),
                ..
            }) => assert_eq!(folder, PathBuf::from("/tmp/task")),
            _ => panic!("expected worktrees ship"),
        }
    }

    #[test]
    fn worktrees_pr_parses() {
        let cli = Cli::try_parse_from(["baton", "worktrees", "pr", "/tmp/task", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Worktrees {
                command: Some(WorktreesCommand::Pr { folder, json: true }),
                ..
            }) => assert_eq!(folder, PathBuf::from("/tmp/task")),
            _ => panic!("expected worktrees pr"),
        }
    }

    #[test]
    fn policy_commands_parse() {
        let cli =
            Cli::try_parse_from(["baton", "policy", "check", "/tmp/p.json", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Policy {
                command: PolicyCommand::Check { file, json: true },
            }) => assert_eq!(file, PathBuf::from("/tmp/p.json")),
            _ => panic!("expected policy check"),
        }
        let cli = Cli::try_parse_from(["baton", "policy", "show", "--json"]).unwrap();
        match cli.command {
            Some(Commands::Policy {
                command: PolicyCommand::Show { json: true },
            }) => {}
            _ => panic!("expected policy show"),
        }
    }

    #[test]
    fn worktrees_restore_parses_and_conflicts_with_clean() {
        let cli = Cli::try_parse_from(["baton", "worktrees", "--restore", "/tmp/task", "--json"])
            .unwrap();
        match cli.command {
            Some(Commands::Worktrees {
                restore: Some(folder),
                json: true,
                ..
            }) => assert_eq!(folder, PathBuf::from("/tmp/task")),
            _ => panic!("expected worktrees --restore"),
        }
        assert!(
            Cli::try_parse_from(["baton", "worktrees", "--restore", "/tmp/task", "--clean",])
                .is_err()
        );
    }

    #[test]
    fn worktrees_list_and_clean_still_parse() {
        let cli = Cli::try_parse_from(["baton", "worktrees", "--clean", "--force"]).unwrap();
        match cli.command {
            Some(Commands::Worktrees {
                command: None,
                clean: true,
                force: true,
                ..
            }) => {}
            _ => panic!("expected worktrees --clean --force"),
        }
    }
}
