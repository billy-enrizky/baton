//! Minimal MCP server exposing baton's durable thread state to coding agents.
//! The default is writable with bounded mutations: send, queue clear, fork,
//! orchestration start over stdio, and orchestration settle. `--read-only`
//! hides those mutating tools and refuses queue clear.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::orchestrate;
use crate::process;
use crate::status::{self, ThreadStatus, TurnStatus};
use crate::store::{
    BatonStore, MessageRow, NewAuditEvent, NewOrchestrationRun, StartBudgetAppend, ThreadRow,
    TurnRow,
};
use crate::usage::{format_usage_line, sum_usage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpAccess {
    ReadWrite,
    ReadOnly,
}

/// A transport scope on the HTTP bearer token. Operate includes read, and
/// admin includes operate and read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum McpScope {
    Read,
    Operate,
    Admin,
}

impl McpScope {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "read" => Some(Self::Read),
            "operate" => Some(Self::Operate),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Operate => "operate",
            Self::Admin => "admin",
        }
    }
}

pub fn known_tool_names() -> Vec<String> {
    tool_descriptors(McpAccess::ReadWrite)
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpTransport {
    Stdio,
    Http,
}

pub(crate) struct OrchestrationRequest {
    pub goal: String,
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub provider: crate::types::ProviderId,
    pub model: String,
    pub max_tasks: usize,
    pub plan_file: Option<PathBuf>,
    pub permission_mode: crate::types::PermissionMode,
    pub timeout: Duration,
}

pub(crate) struct OrchestrationStart {
    goal: String,
    cwd: PathBuf,
    max_tasks: usize,
    plan_file: Option<PathBuf>,
    timeout: Duration,
    asynchronous: bool,
}

#[cfg(test)]
type OrchestrationRunner = Box<
    dyn Fn(
            &OrchestrationRequest,
            &orchestrate::OrchestrationCancel,
        ) -> Result<orchestrate::RunReport>
        + Send
        + Sync,
>;

#[cfg(test)]
type OrchestrationAsyncSpawner =
    Box<dyn Fn(&OrchestrationRequest, &str) -> Result<u32> + Send + Sync>;

pub struct McpServer {
    store: BatonStore,
    store_path: PathBuf,
    home: PathBuf,
    cwd: PathBuf,
    shutdown: Arc<AtomicBool>,
    http_waits: Arc<AtomicUsize>,
    max_starts_per_day: Option<u32>,
    access: McpAccess,
    transport: McpTransport,
    permission_mode: crate::types::PermissionMode,
    allowed_tools: Option<BTreeSet<String>>,
    allowed_projects: Vec<String>,
    scope: Option<McpScope>,
    /// Why the server fell back to read-only, when a live host owns the store.
    client_notice: Option<String>,
    #[cfg(test)]
    orchestration_runner: Option<OrchestrationRunner>,
    #[cfg(test)]
    orchestration_async_spawner: Option<OrchestrationAsyncSpawner>,
}

impl McpServer {
    pub fn new(store: BatonStore, home: PathBuf, cwd: PathBuf) -> Self {
        Self {
            store,
            store_path: home.join("baton.sqlite"),
            home,
            cwd,
            shutdown: Arc::new(AtomicBool::new(false)),
            http_waits: Arc::new(AtomicUsize::new(0)),
            max_starts_per_day: None,
            access: McpAccess::ReadWrite,
            transport: McpTransport::Stdio,
            permission_mode: crate::types::PermissionMode::Default,
            allowed_tools: None,
            allowed_projects: Vec::new(),
            scope: None,
            client_notice: None,
            #[cfg(test)]
            orchestration_runner: None,
            #[cfg(test)]
            orchestration_async_spawner: None,
        }
    }

    pub fn read_only(mut self) -> Self {
        self.access = McpAccess::ReadOnly;
        self
    }

    pub fn with_http(mut self) -> Self {
        self.transport = McpTransport::Http;
        self
    }

    /// Points the HTTP wait path at the server's database when it is not the
    /// default `$BATON_HOME/baton.sqlite`.
    pub fn with_store_path(mut self, path: PathBuf) -> Self {
        self.store_path = path;
        self
    }

    /// Shares the HTTP server's stop flag so an in-flight wait exits promptly
    /// instead of holding a blocking worker for its whole timeout.
    pub fn with_shutdown(mut self, shutdown: Arc<AtomicBool>) -> Self {
        self.shutdown = shutdown;
        self
    }

    /// Overrides the daily accepted-start budget from `config.json`.
    pub fn with_max_starts_per_day(mut self, cap: Option<u32>) -> Self {
        self.max_starts_per_day = cap;
        self
    }

    pub fn with_permission_mode(mut self, mode: crate::types::PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    pub fn with_allowed_tools(mut self, tools: impl IntoIterator<Item = String>) -> Self {
        self.allowed_tools = Some(tools.into_iter().collect());
        self
    }

    /// Restricts send, fork, and queue clear to threads under these
    /// canonical project roots. An empty list allows every project.
    pub fn with_allowed_projects(mut self, roots: Vec<String>) -> Self {
        self.allowed_projects = roots;
        self
    }

    /// Restricts the transport to read, operate, or admin scope. None keeps
    /// every mutating tool available, matching the pre-scope behavior.
    pub fn with_scope(mut self, scope: Option<McpScope>) -> Self {
        self.scope = scope;
        self
    }

    /// Records the host that forced read-only access, so the initialize
    /// instructions explain why mutations are unavailable.
    pub fn with_client_notice(mut self, notice: String) -> Self {
        self.client_notice = Some(notice);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_orchestration_runner(mut self, runner: OrchestrationRunner) -> Self {
        self.orchestration_runner = Some(runner);
        self
    }

    fn audit_actor(&self) -> &'static str {
        match self.transport {
            McpTransport::Stdio => crate::audit::MCP_STDIO_ACTOR,
            McpTransport::Http => crate::audit::MCP_HTTP_ACTOR,
        }
    }

    fn require_thread_project(&self, thread: &ThreadRow, projects: &[String]) -> Result<()> {
        let cwd = std::path::Path::new(&thread.cwd);
        // A thread created with a relative -C path stores it verbatim, so it
        // must resolve against this server's start directory, not the MCP
        // process's inherited cwd.
        let resolved = if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            self.cwd.join(cwd)
        };
        if crate::grants::allows_project(projects, &resolved) {
            return Ok(());
        }
        anyhow::bail!(
            "not_permitted: thread {} is outside the allowed projects",
            &thread.id[..8.min(thread.id.len())]
        )
    }

    fn mutation_audit(
        &self,
        thread_id: &str,
        action: crate::audit::AuditAction,
        payload: &Value,
    ) -> Result<NewAuditEvent> {
        let environment = crate::claim::ensure_installation_id(&self.home)?;
        crate::audit::event(
            self.audit_actor(),
            &environment,
            Some(thread_id),
            Some(thread_id),
            action,
            payload,
        )
    }

    pub fn handle(&self, frame: Value) -> Option<Value> {
        self.handle_with(frame, None)
    }

    /// Handles one frame under a registry grant when the HTTP request carried
    /// one, otherwise under the server-wide scope.
    pub fn handle_with(&self, frame: Value, grant: Option<&TokenGrant>) -> Option<Value> {
        let scope = self.effective_scope(grant);
        let projects = self.effective_projects(grant);
        let id = frame.get("id").cloned()?;
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                let mut instructions = if self.access == McpAccess::ReadOnly {
                    "Use baton_doctor, baton_status, baton_threads, baton_turns, baton_queue, baton_messages, baton_search, baton_processes, baton_latest_diff, baton_agents, baton_orchestration_runs, baton_orchestration_wait, and baton_orchestration_report to inspect the local baton store, provider readiness, and durable orchestration runs. baton_messages pages through a thread's stored history with before=<oldest message id>; read that history there instead of parsing provider transcript files. This server is read-only; baton_fork, baton_send, baton_orchestration_settle, baton_orchestration_start, and queue clearing are disabled.".to_string()
                } else {
                    "Use baton_doctor, baton_status, baton_threads, baton_turns, baton_queue, baton_messages, baton_search, baton_processes, baton_latest_diff, baton_agents, baton_orchestration_runs, baton_orchestration_wait, and baton_orchestration_report to inspect the local baton store, provider readiness, and durable orchestration runs. baton_messages pages through a thread's stored history with before=<oldest message id>; read that history there instead of parsing provider transcript files. baton_fork creates a new thread from an existing conversation; set native=true for a Codex or OpenCode native fork. baton_send queues a follow-up for a thread through the same durable queue the TUI drains after the current turn.".to_string()
                };
                if self.transport == McpTransport::Http {
                    instructions.push_str(
                        " baton_orchestration_start is available only over stdio. baton_orchestration_wait runs outside the HTTP server lock, so other tools keep answering while it waits.",
                    );
                    if !projects.is_empty() {
                        instructions.push_str(&format!(
                            " This HTTP token is limited to {} project root(s).",
                            projects.len()
                        ));
                    }
                    match scope {
                        Some(McpScope::Read) => instructions.push_str(
                            " This HTTP token allows read scope; baton_fork, baton_send, queue clear, and baton_orchestration_settle are blocked.",
                        ),
                        Some(McpScope::Operate) => instructions.push_str(
                            " This HTTP token allows read and operate scope; baton_fork and baton_send are allowed, while queue clear and baton_orchestration_settle are blocked.",
                        ),
                        Some(McpScope::Admin) => instructions.push_str(
                            " This HTTP token allows admin scope for every HTTP-available mutating tool; baton_orchestration_start remains stdio-only.",
                        ),
                        None => instructions.push_str(" This HTTP token allows all scopes."),
                    }
                } else if self.access == McpAccess::ReadOnly {
                    instructions
                        .push_str(" baton_orchestration_start is disabled on a read-only server.");
                } else {
                    instructions.push_str(" baton_orchestration_start starts a durable orchestration run over stdio; it requires confirm=true and waits for the settled report unless async=true, which returns the run id immediately and leaves a detached baton process running it. Provider, model, and effort fields are ignored.");
                }
                if self.transport == McpTransport::Stdio && self.access != McpAccess::ReadOnly {
                    if let Ok(Some(cap)) = self.effective_max_starts_per_day() {
                        instructions.push_str(&format!(
                            " Orchestration starts are limited to {cap} accepted runs per UTC day."
                        ));
                    }
                }
                if let Some(notice) = &self.client_notice {
                    instructions.push(' ');
                    instructions.push_str(notice);
                }
                if let Some(allowed) = &self.allowed_tools {
                    instructions.push_str(&format!(
                        " This server allows only these tools: {}.",
                        allowed.iter().cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
                Ok(json!({
                    "protocolVersion": params
                        .get("protocolVersion")
                        .and_then(Value::as_str)
                        .unwrap_or("2024-11-05"),
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "baton",
                        "version": env!("CARGO_PKG_VERSION"),
                        "title": "Baton thread state"
                    },
                    "instructions": instructions
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.visible_tools(scope) })),
            "tools/call" => {
                if let Some(reason) = self.refusal_reason(&params, scope) {
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32003, "message": reason }
                    }));
                }
                self.call_tool(&params, scope, projects)
            }
            _ => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("unknown method {method}") }
                }));
            }
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32602, "message": error.to_string() }
            }),
        })
    }

    fn effective_scope(&self, grant: Option<&TokenGrant>) -> Option<McpScope> {
        grant.map(|grant| grant.scope).or(self.scope)
    }

    fn effective_projects<'a>(&'a self, grant: Option<&'a TokenGrant>) -> &'a [String] {
        grant
            .map(|grant| grant.projects.as_slice())
            .unwrap_or(&self.allowed_projects)
    }

    fn refusal_reason(&self, params: &Value, scope: Option<McpScope>) -> Option<String> {
        let name = params.get("name").and_then(Value::as_str)?;
        if let Some(allowed) = &self.allowed_tools {
            if !allowed.contains(name) {
                return Some(format!("MCP server does not allow {name}"));
            }
        }
        if !scope_allows(scope, name, params) {
            let required = required_scope(name, params);
            let allowed = scope.map(McpScope::as_str).unwrap_or("all");
            return Some(format!(
                "{allowed} scope refuses {name}; it requires {} scope",
                required.as_str()
            ));
        }
        if name == "baton_orchestration_start" && self.transport == McpTransport::Http {
            return Some("baton_orchestration_start is available only over stdio".to_string());
        }
        if self.access != McpAccess::ReadOnly {
            return None;
        }
        if name == "baton_fork" {
            return Some("read-only MCP server refuses baton_fork".to_string());
        }
        if name == "baton_send" {
            return Some("read-only MCP server refuses baton_send".to_string());
        }
        if name == "baton_orchestration_settle" {
            return Some("read-only MCP server refuses baton_orchestration_settle".to_string());
        }
        if name == "baton_orchestration_start" {
            return Some("read-only MCP server refuses baton_orchestration_start".to_string());
        }
        if name == "baton_queue"
            && params
                .get("arguments")
                .and_then(|arguments| arguments.get("clear"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            return Some("read-only MCP server refuses baton_queue".to_string());
        }
        None
    }

    fn visible_tools(&self, scope: Option<McpScope>) -> Vec<Value> {
        let mut tools = tool_descriptors(self.access);
        if self.transport == McpTransport::Http {
            tools.retain(|tool| tool["name"] != "baton_orchestration_start");
        }
        if let Some(allowed) = &self.allowed_tools {
            tools.retain(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| allowed.contains(name))
            });
        }
        tools.retain(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| scope_allows(scope, name, &json!({})))
        });
        tools
    }

    fn call_tool(
        &self,
        params: &Value,
        scope: Option<McpScope>,
        projects: &[String],
    ) -> Result<Value> {
        let _ = scope;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("missing tool name"))?;
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        match self.tool_value(name, &arguments, projects) {
            Ok(value) => Ok(tool_content(&value, false)),
            Err(error) => Ok(tool_content(&json!({ "error": error.to_string() }), true)),
        }
    }

    fn orchestration_wait(&self, arguments: &Value) -> Result<Value> {
        if self.transport == McpTransport::Http {
            anyhow::bail!("baton_orchestration_wait over HTTP must run outside the server lock");
        }
        wait_orchestration(&self.store, &self.cwd, arguments, None)
    }
}

fn wait_orchestration(
    store: &BatonStore,
    cwd: &Path,
    arguments: &Value,
    cancel: Option<&AtomicBool>,
) -> Result<Value> {
    let requested = arguments
        .get("run")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|run| !run.is_empty())
        .ok_or_else(|| anyhow::anyhow!("run is required"))?;
    let timeout = match arguments.get("timeout_seconds") {
        None | Some(Value::Null) => 60.0,
        Some(value) => value
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("timeout_seconds must be a positive number"))?,
    };
    if !timeout.is_finite() || timeout <= 0.0 {
        anyhow::bail!("timeout_seconds must be a positive number");
    }
    let timeout = Duration::from_secs_f64(timeout.min(600.0));
    let started = Instant::now();
    let mut resolved: Option<String> = None;
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            anyhow::bail!("wait cancelled");
        }
        if resolved.is_none() {
            resolved = orchestrate::resolve_run_id_opt(store, requested)?;
        }
        let run = match &resolved {
            Some(run_id) => Some(
                store
                    .find_orchestration_runs(run_id)?
                    .into_iter()
                    .find(|run| run.id == *run_id)
                    .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?,
            ),
            None => None,
        };
        let status = run
            .as_ref()
            .map(|run| run.status.clone())
            .unwrap_or_else(|| "starting".to_string());
        let settled = run.as_ref().is_some_and(|run| run.status != "running");
        let remaining = timeout.saturating_sub(started.elapsed());
        if settled || remaining.is_zero() {
            let run_id = resolved.clone().unwrap_or_else(|| requested.to_string());
            let mut value = json!({
                "schema_version": orchestrate::SCHEMA_VERSION,
                "run_id": run_id,
                "settled": settled,
                "timed_out": !settled,
                "waited_ms": started.elapsed().as_millis() as u64,
                "status": status,
            });
            if settled {
                match orchestrate::report_from_rows(store, cwd, &run_id) {
                    Ok(report) => value["report"] = orchestrate::to_json(&report),
                    Err(error) => value["report_error"] = json!(error.to_string()),
                }
            }
            return Ok(value);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(200)));
    }
}

impl McpServer {
    fn orchestration_start(&self, arguments: &Value) -> Result<Value> {
        if self.transport == McpTransport::Http {
            anyhow::bail!("baton_orchestration_start is available only over stdio");
        }
        if self.access == McpAccess::ReadOnly {
            anyhow::bail!("read-only MCP server refuses baton_orchestration_start");
        }
        let args = self.orchestration_start_args(arguments)?;
        let registry = crate::roles::load(&self.home)?;
        let role = registry.get(orchestrate::coordinator_role_for(
            &args.goal,
            args.plan_file.as_deref(),
        ));
        let provider = role.provider;
        let model = orchestrate::role_model(role, &self.home);
        let request_id = uuid::Uuid::new_v4().to_string();
        let environment = crate::claim::ensure_installation_id(&self.home)?;
        let async_run_id = args.asynchronous.then(|| uuid::Uuid::new_v4().to_string());
        let payload = json!({
            "goal": &args.goal,
            "cwd": args.cwd.display().to_string(),
            "max_tasks": args.max_tasks,
            "plan_file": args.plan_file.as_ref().map(|path| path.display().to_string()),
            "timeout_seconds": args.timeout.as_secs(),
            "permission_mode": self.permission_mode.as_str(),
            "async": args.asynchronous,
            "run_id": async_run_id.as_deref(),
        });
        let audit = crate::audit::event_with_result(
            self.audit_actor(),
            &environment,
            Some(&request_id),
            None,
            crate::audit::AuditAction::OrchestrationStartRequest,
            &payload,
            "accepted",
        )?;
        if let Some(cap) = self.effective_max_starts_per_day()? {
            let since = utc_day_start(chrono::Utc::now());
            match self
                .store
                .append_start_request_within_budget(&audit, &since, cap)?
            {
                StartBudgetAppend::Accepted(_) => {}
                StartBudgetAppend::Refused { used, cap } => {
                    let source = if self.max_starts_per_day.is_some() {
                        "--max-starts-per-day"
                    } else {
                        "mcp.maxStartsPerDay"
                    };
                    anyhow::bail!(
                        "orchestration start budget exhausted: {used}/{cap} accepted today; raise {source} or retry after 00:00 UTC"
                    );
                }
            }
        } else {
            self.store.append_audit_event(&audit)?;
        }
        let request = OrchestrationRequest {
            goal: args.goal,
            cwd: args.cwd,
            home: self.home.clone(),
            provider,
            model,
            max_tasks: args.max_tasks,
            plan_file: args.plan_file,
            permission_mode: self.permission_mode,
            timeout: args.timeout,
        };
        if let Some(run_id) = async_run_id {
            let pid = self.spawn_orchestration_child(&request, &run_id)?;
            return Ok(json!({
                "schema_version": 1,
                "started_by": "mcp",
                "async": true,
                "run_id": run_id,
                "status": "starting",
                "pid": pid,
                "audit_request_id": request_id,
            }));
        }
        let report = self.run_orchestration(&request)?;
        Ok(json!({
            "schema_version": 1,
            "started_by": "mcp",
            "audit_request_id": request_id,
            "report": orchestrate::to_json(&report),
        }))
    }

    /// Start a detached `baton orchestrate` process so the run outlives this
    /// server. The child reuses the same home and working directory, writes
    /// its progress to the store, and is reaped on a short-lived thread.
    fn spawn_orchestration_child(
        &self,
        request: &OrchestrationRequest,
        run_id: &str,
    ) -> Result<u32> {
        orchestrate::validate_run_id(run_id)?;
        #[cfg(test)]
        if let Some(spawner) = &self.orchestration_async_spawner {
            return spawner(request, run_id);
        }
        let executable = std::env::current_exe().context("cannot find the baton executable")?;
        let home = request
            .home
            .canonicalize()
            .unwrap_or_else(|_| request.home.clone());
        let mut command = std::process::Command::new(executable);
        if let Some(flag) = child_permission_flag(request.permission_mode) {
            command.arg(flag);
        }
        command
            .arg("orchestrate")
            .arg("--run-id")
            .arg(run_id)
            .arg("--max-tasks")
            .arg(request.max_tasks.to_string())
            .arg("--json");
        if let Some(plan) = &request.plan_file {
            command.arg("--plan-file").arg(plan);
        }
        command
            .arg("--")
            .arg(&request.goal)
            .current_dir(&request.cwd)
            .env("BATON_HOME", &home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command
            .spawn()
            .context("cannot start the orchestration process")?;
        let pid = child.id();
        let reaper_home = home;
        let reaper_goal = request.goal.clone();
        let reaper_provider = request.provider;
        let reaper_model = request.model.clone();
        let reaper_run_id = run_id.to_string();
        std::thread::spawn(move || {
            let Ok(status) = child.wait() else {
                return;
            };
            if status.success() {
                return;
            }
            if let Err(error) = record_failed_async_run(
                &reaper_home,
                &reaper_run_id,
                pid,
                &reaper_goal,
                reaper_provider,
                &reaper_model,
                status,
            ) {
                eprintln!("baton mcp: cannot record the failed async run: {error}");
            }
        });
        Ok(pid)
    }

    fn run_orchestration(&self, request: &OrchestrationRequest) -> Result<orchestrate::RunReport> {
        let cancel = Arc::new(orchestrate::OrchestrationCancel::new());
        let (finished_sender, finished_receiver) = std::sync::mpsc::channel();
        let watcher_cancel = cancel.clone();
        let timeout = request.timeout;
        let watcher = std::thread::spawn(move || {
            if finished_receiver.recv_timeout(timeout).is_err() {
                watcher_cancel.cancel();
            }
        });
        #[cfg(test)]
        if let Some(runner) = &self.orchestration_runner {
            let result = runner(request, cancel.as_ref());
            let _ = finished_sender.send(());
            let _ = watcher.join();
            return result;
        }
        let result = orchestrate::run_with_progress(
            &request.goal,
            &request.cwd,
            &request.home,
            request.provider,
            &request.model,
            request.max_tasks,
            request.plan_file.as_deref(),
            &self.store,
            request.permission_mode,
            None,
            Some(cancel.as_ref()),
        );
        let _ = finished_sender.send(());
        let _ = watcher.join();
        result
    }

    fn effective_max_starts_per_day(&self) -> Result<Option<u32>> {
        // Validate the config even when the CLI overrides the value, so a
        // malformed budget cannot be hidden by a flag.
        let config_cap = crate::config::mcp_max_starts_per_day(&self.home)?;
        Ok(self.max_starts_per_day.or(config_cap))
    }

    fn orchestration_start_args(&self, arguments: &Value) -> Result<OrchestrationStart> {
        if arguments.get("confirm").and_then(Value::as_bool) != Some(true) {
            anyhow::bail!("confirm must be true to start orchestration");
        }
        let goal = arguments
            .get("goal")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if goal.is_empty() {
            anyhow::bail!("goal is required");
        }
        if goal.len() > orchestrate::MAX_ORCHESTRATION_GOAL_BYTES {
            anyhow::bail!(
                "orchestration goal exceeds {} bytes",
                orchestrate::MAX_ORCHESTRATION_GOAL_BYTES
            );
        }
        let max_tasks = match arguments.get("max_tasks") {
            None => 4usize,
            Some(value) => value
                .as_u64()
                .filter(|value| (1..=orchestrate::MAX_TASKS as u64).contains(value))
                .ok_or_else(|| anyhow::anyhow!("max_tasks must be an integer between 1 and 16"))?
                as usize,
        };
        let timeout = match arguments.get("timeout_seconds") {
            None => Duration::from_secs(600),
            Some(value) => Duration::from_secs(
                value
                    .as_u64()
                    .filter(|value| (1..=3600).contains(value))
                    .ok_or_else(|| {
                        anyhow::anyhow!("timeout_seconds must be an integer between 1 and 3600")
                    })?,
            ),
        };
        let asynchronous = match arguments.get("async") {
            None | Some(Value::Null) => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| anyhow::anyhow!("async must be a boolean"))?,
        };
        let cwd = self.orchestration_cwd(arguments)?;
        let plan_file = self.orchestration_plan_file(&cwd, arguments)?;
        Ok(OrchestrationStart {
            goal,
            cwd,
            max_tasks,
            plan_file,
            timeout,
            asynchronous,
        })
    }

    fn orchestration_cwd(&self, arguments: &Value) -> Result<PathBuf> {
        let raw = match arguments.get("cwd") {
            None => "",
            Some(Value::String(value)) => value.as_str(),
            Some(_) => anyhow::bail!("cwd must be a string"),
        };
        let server_cwd = self.cwd.canonicalize().unwrap_or_else(|_| self.cwd.clone());
        let candidate = if raw.trim().is_empty() {
            server_cwd.clone()
        } else {
            let path = Path::new(raw);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                server_cwd.join(path)
            }
        };
        let canonical = candidate.canonicalize().with_context(|| {
            format!("cwd is not an existing directory: {}", candidate.display())
        })?;
        if !canonical.is_dir() {
            anyhow::bail!("cwd is not an existing directory: {}", canonical.display());
        }
        if !canonical.starts_with(&server_cwd) {
            anyhow::bail!("cwd must stay inside the server working directory");
        }
        Ok(canonical)
    }

    fn orchestration_plan_file(&self, cwd: &Path, arguments: &Value) -> Result<Option<PathBuf>> {
        let raw = match arguments.get("plan_file") {
            None => return Ok(None),
            Some(Value::String(value)) => value.trim(),
            Some(_) => anyhow::bail!("plan_file must be a string"),
        };
        if raw.is_empty() {
            anyhow::bail!("plan_file must not be empty");
        }
        let path = Path::new(raw);
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
        let metadata = std::fs::symlink_metadata(&candidate).with_context(|| {
            format!(
                "plan_file is not an existing regular file: {}",
                candidate.display()
            )
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            anyhow::bail!(
                "plan_file is not an existing regular file: {}",
                candidate.display()
            );
        }
        if metadata.len() > orchestrate::MAX_PLAN_BYTES as u64 {
            anyhow::bail!(
                "orchestration plan exceeds {} bytes",
                orchestrate::MAX_PLAN_BYTES
            );
        }
        let canonical = candidate.canonicalize().with_context(|| {
            format!(
                "plan_file is not an existing regular file: {}",
                candidate.display()
            )
        })?;
        if !canonical.starts_with(cwd) {
            anyhow::bail!("plan_file must stay inside the working directory");
        }
        Ok(Some(canonical))
    }

    fn tool_value(&self, name: &str, arguments: &Value, projects: &[String]) -> Result<Value> {
        match name {
            "baton_status" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                Ok(status::to_json(&self.status_for(&thread)?))
            }
            "baton_wait" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                let timeout = arguments
                    .get("timeout_seconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(60.0);
                if !timeout.is_finite() || timeout <= 0.0 {
                    anyhow::bail!("timeout_seconds must be a positive number");
                }
                let timeout = Duration::from_secs_f64(timeout.min(600.0));
                let started = Instant::now();
                loop {
                    let turns = self.store.list_turn_records(&thread.id)?;
                    let latest = turns.last();
                    let settled = latest.map(|turn| turn.phase.is_terminal()).unwrap_or(true);
                    let remaining = timeout.saturating_sub(started.elapsed());
                    if settled || remaining.is_zero() {
                        let thread = self.store.get_thread(&thread.id)?.unwrap_or(thread);
                        let status = self.status_for(&thread)?;
                        return Ok(json!({
                            "schema_version": status::SCHEMA_VERSION,
                            "thread_id": thread.id,
                            "settled": settled,
                            "timed_out": !settled,
                            "waited_ms": started.elapsed().as_millis() as u64,
                            "latest_turn": latest.map(turn_json),
                            "status": status::to_json(&status),
                        }));
                    }
                    std::thread::sleep(remaining.min(Duration::from_millis(200)));
                }
            }
            "baton_threads" => {
                let all = arguments
                    .get("all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let archived = arguments
                    .get("archived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut threads = match archived {
                    true if all => self.store.list_threads_all(None)?,
                    true => self.store.list_threads_for_path_display_all(&self.cwd)?,
                    false if all => self.store.list_threads(None)?,
                    false => self.store.list_threads_for_path(&self.cwd)?,
                };
                if archived {
                    threads.retain(|thread| thread.archived_at.is_some());
                }
                let mut values = Vec::new();
                for thread in &threads {
                    let mut value = status::to_json(&self.status_for(thread)?);
                    if archived {
                        if let Some(row) = value.as_object_mut() {
                            row.insert("archived_at".into(), json!(thread.archived_at));
                        }
                    }
                    values.push(value);
                }
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "count": values.len(),
                    "threads": values,
                }))
            }
            "baton_turns" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                let turns = self.store.list_turn_records(&thread.id)?;
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "thread_id": thread.id,
                    "title": thread.title,
                    "count": turns.len(),
                    "turns": turns.iter().map(turn_json).collect::<Vec<_>>(),
                }))
            }
            "baton_agents" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                let rows = self.store.list_subagents(&thread.id)?;
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "thread_id": thread.id,
                    "title": thread.title,
                    "count": rows.len(),
                    "subagents": rows.iter().map(|row| json!({
                        "id": row.id,
                        "turn": row.turn,
                        "provider": row.provider,
                        "call_id": row.call_id,
                        "name": row.name,
                        "detail": row.detail,
                        "effort": row.effort,
                        "status": row.status,
                        "started_at": row.started_at,
                        "finished_at": row.finished_at,
                    })).collect::<Vec<_>>(),
                }))
            }
            "baton_activity" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                let turns = self.store.list_turn_records(&thread.id)?;
                let messages = self.store.list_messages(&thread.id)?;
                let usage = self.store.list_usage(Some(&thread.id))?;
                let rows = crate::activity::build(&thread, &turns, &messages, &usage);
                Ok(crate::activity::to_json(&thread.id, &rows))
            }
            "baton_memories" => {
                let all = arguments
                    .get("all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let cwd = arguments
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        argument_thread(arguments)
                            .and_then(|id| self.store.get_thread(id).ok().flatten())
                            .map(|thread| thread.cwd)
                    })
                    .unwrap_or_else(|| self.cwd.to_string_lossy().to_string());
                let rows = if all {
                    self.store.list_all_memories()?
                } else {
                    self.store
                        .list_memories(&crate::memory::project_key(&cwd))?
                };
                Ok(json!({
                    "schema_version": 1,
                    "count": rows.len(),
                    "memories": rows.iter().map(memory_json).collect::<Vec<_>>(),
                }))
            }
            "baton_queue" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                if arguments
                    .get("clear")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    self.require_thread_project(&thread, projects)?;
                    let audit = self.mutation_audit(
                        &thread.id,
                        crate::audit::AuditAction::QueueClear,
                        &json!({ "thread_id": thread.id, "clear": true }),
                    )?;
                    self.store
                        .clear_queued_messages_with_audit(&thread.id, &audit)?;
                    return Ok(json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": thread.id,
                        "title": thread.title,
                        "cleared": true,
                        "count": 0,
                        "messages": [],
                    }));
                }
                let messages = self.store.list_queued_messages(&thread.id)?;
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "thread_id": thread.id,
                    "title": thread.title,
                    "cleared": false,
                    "count": messages.len(),
                    "messages": messages,
                }))
            }
            "baton_send" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                self.require_thread_project(&thread, projects)?;
                if let Some(policy) = crate::policy::load()? {
                    if let Some(reason) = policy.provider_denial(&thread.provider_key) {
                        anyhow::bail!("{reason}");
                    }
                }
                if thread.archived_at.is_some() {
                    anyhow::bail!("thread {} is archived", thread.id);
                }
                let text = arguments
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("text is required"))?;
                if text.trim().is_empty() {
                    anyhow::bail!("text cannot be empty");
                }
                if text.len() > 64 * 1024 {
                    anyhow::bail!("text is too long (max 65536 bytes)");
                }
                let audit = self.mutation_audit(
                    &thread.id,
                    crate::audit::AuditAction::QueueAdd,
                    &json!({
                        "thread_id": thread.id,
                        "bytes": text.len(),
                    }),
                )?;
                self.store
                    .enqueue_message_with_audit(&thread.id, text, &audit)?;
                let messages = self.store.list_queued_messages(&thread.id)?;
                let wait = arguments
                    .get("wait")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if wait {
                    let timeout = arguments
                        .get("timeout_seconds")
                        .and_then(Value::as_f64)
                        .unwrap_or(60.0);
                    if !timeout.is_finite() || timeout <= 0.0 {
                        anyhow::bail!("timeout_seconds must be a positive number");
                    }
                    let timeout = Duration::from_secs_f64(timeout.min(600.0));
                    let started = Instant::now();
                    loop {
                        let queued = self.store.list_queued_messages(&thread.id)?;
                        let still_queued = queued.iter().any(|message| message == text);
                        let turns = self.store.list_turn_records(&thread.id)?;
                        let latest = turns.last();
                        let running = latest.is_some_and(|turn| !turn.phase.is_terminal());
                        let settled = !still_queued && !running;
                        let remaining = timeout.saturating_sub(started.elapsed());
                        if settled || remaining.is_zero() {
                            let thread = self.store.get_thread(&thread.id)?.unwrap_or(thread);
                            let status = self.status_for(&thread)?;
                            return Ok(json!({
                                "schema_version": status::SCHEMA_VERSION,
                                "thread_id": thread.id,
                                "title": thread.title,
                                "queued": true,
                                "count": queued.len(),
                                "messages": queued,
                                "settled": settled,
                                "timed_out": !settled,
                                "waited_ms": started.elapsed().as_millis() as u64,
                                "latest_turn": latest.map(turn_json),
                                "status": status::to_json(&status),
                            }));
                        }
                        std::thread::sleep(remaining.min(Duration::from_millis(200)));
                    }
                }
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "thread_id": thread.id,
                    "title": thread.title,
                    "queued": true,
                    "count": messages.len(),
                    "messages": messages,
                }))
            }
            "baton_messages" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 200) as usize;
                let before = match arguments.get("before") {
                    None | Some(Value::Null) => None,
                    Some(value) => {
                        Some(value.as_i64().filter(|before| *before > 0).ok_or_else(|| {
                            anyhow::anyhow!("before must be a positive message id")
                        })?)
                    }
                };
                let messages = match before {
                    Some(before) => self.store.list_messages_before(&thread.id, before, limit)?,
                    None => self.store.list_recent_messages(&thread.id, limit)?,
                };
                let has_more = match messages.first() {
                    Some(first) => !self
                        .store
                        .list_messages_before(&thread.id, first.id, 1)?
                        .is_empty(),
                    None => false,
                };
                let next_before = if has_more {
                    messages.first().map(|message| message.id)
                } else {
                    None
                };
                // A host publishes the partial reply for a running turn. One
                // store read returns the text and its metadata, so a turn that
                // starts between queries cannot mix the rows.
                let live = if before.is_none() {
                    self.store.live_reply_record(&thread.id)?.map(|record| {
                        json!({
                            "thread_id": thread.id.clone(),
                            "turn": record.turn,
                            "provider": record.provider,
                            "model": record.model,
                            "text": record.text,
                            "streaming": true,
                        })
                    })
                } else {
                    None
                };
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "thread_id": thread.id,
                    "title": thread.title,
                    "count": messages.len(),
                    "messages": messages.iter().map(message_json).collect::<Vec<_>>(),
                    "has_more": has_more,
                    "next_before": next_before,
                    "live": live,
                }))
            }
            "baton_search" => {
                let query = arguments
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|query| !query.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("query is required"))?;
                let all = arguments
                    .get("all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 200) as usize;
                let cwd = (!all).then(|| self.cwd.to_string_lossy().to_string());
                let results = self.store.search_messages(cwd.as_deref(), query, limit)?;
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "query": query,
                    "all": all,
                    "count": results.len(),
                    "results": results.iter().map(|result| json!({
                        "kind": if result.role == "thread" { "thread" } else { "message" },
                        "thread_id": result.thread_id,
                        "title": result.title,
                        "message_id": result.message_id,
                        "turn": result.turn,
                        "role": result.role,
                        "provider": result.provider,
                        "model": result.model,
                        "text": result.text,
                        "created_at": result.created_at,
                    })).collect::<Vec<_>>(),
                }))
            }
            "baton_latest_diff" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                let diff = self
                    .store
                    .list_messages(&thread.id)?
                    .into_iter()
                    .rev()
                    .find(|message| message.role == "diff");
                Ok(match diff {
                    Some(diff) => json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": thread.id,
                        "title": thread.title,
                        "turn": diff.turn,
                        "diff": diff.text,
                    }),
                    None => json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": thread.id,
                        "title": thread.title,
                        "turn": null,
                        "diff": null,
                    }),
                })
            }
            "baton_doctor" => {
                let report = crate::doctor::build(&self.home, &self.cwd, &self.store)?;
                Ok(crate::doctor::to_json(&report))
            }
            "baton_orchestration_runs" => {
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(10)
                    .clamp(1, 100) as usize;
                let all = arguments
                    .get("all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut runs = self.store.list_orchestration_runs(500)?;
                if !all {
                    runs.retain(|run| run.archived_at.is_none());
                }
                runs.truncate(limit);
                let values = runs
                    .iter()
                    .map(|run| {
                        let tasks = self
                            .store
                            .list_orchestration_tasks(&run.id)
                            .unwrap_or_default();
                        let completed = tasks
                            .iter()
                            .filter(|task| task.status == "completed")
                            .count();
                        let failed = tasks
                            .iter()
                            .filter(|task| task.status == "failed")
                            .count();
                        let cancelled = tasks
                            .iter()
                            .filter(|task| task.status == "cancelled")
                            .count();
                        let needs_input = tasks
                            .iter()
                            .filter(|task| task.status == "needs_input")
                            .count();
                        let running = tasks
                            .iter()
                            .filter(|task| task.status == "running")
                            .count();
                        json!({
                            "run_id": run.id,
                            "goal": run.goal,
                            "status": run.status,
                            "coordinator_provider": run.coordinator_provider.as_str(),
                            "coordinator_model": run.coordinator_model,
                            "summary": run.summary,
                            "dirty_source": run.dirty_source,
                            "worker_baseline": if run.dirty_source { "source snapshot" } else { "HEAD" },
                            "created_at": run.created_at,
                            "finished_at": run.finished_at,
                            "archived_at": run.archived_at,
                            "owner_pid": run.owner_pid,
                            "task_count": tasks.len(),
                            "completed": completed,
                            "failed": failed,
                            "cancelled": cancelled,
                            "needs_input": needs_input,
                            "running": running,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "schema_version": orchestrate::SCHEMA_VERSION,
                    "count": values.len(),
                    "runs": values,
                }))
            }
            "baton_orchestration_report" => {
                let run = arguments
                    .get("run")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|run| !run.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("run is required"))?;
                let report = orchestrate::report_from_rows(&self.store, &self.cwd, run)?;
                Ok(orchestrate::to_json(&report))
            }
            "baton_orchestration_wait" => self.orchestration_wait(arguments),
            "baton_orchestration_start" => self.orchestration_start(arguments),
            "baton_orchestration_settle" => {
                let run = arguments
                    .get("run")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|run| !run.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("run is required"))?;
                let status = arguments
                    .get("status")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("status is required"))?;
                let verdict = match status {
                    "completed" => crate::store::RunVerdict::Completed,
                    "partial" => crate::store::RunVerdict::Partial,
                    "failed" => crate::store::RunVerdict::Failed,
                    "cancelled" => crate::store::RunVerdict::Cancelled,
                    "needs_review" => crate::store::RunVerdict::NeedsReview,
                    "needs_input" => crate::store::RunVerdict::NeedsInput,
                    other => anyhow::bail!(
                        "status must be completed, partial, failed, cancelled, needs_review, or needs_input, not {other}"
                    ),
                };
                let force = arguments
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let run_id = orchestrate::resolve_run_id(&self.store, run)?;
                let environment = crate::claim::ensure_installation_id(&self.home)?;
                let audit = crate::audit::event(
                    self.audit_actor(),
                    &environment,
                    Some(&run_id),
                    None,
                    crate::audit::AuditAction::OrchestrationSettle,
                    &json!({ "run_id": run_id, "verdict": status, "forced": force }),
                )?;
                let settlement = self
                    .store
                    .settle_orchestration_run_with_audit(&run_id, verdict, force, &audit)?;
                Ok(json!({
                    "schema_version": orchestrate::SCHEMA_VERSION,
                    "run_id": run_id,
                    "status": status,
                    "tasks_settled": settlement.tasks,
                    "turns_settled": settlement.turns,
                    "forced": force,
                }))
            }
            "baton_processes" => {
                let rows = self.store.list_provider_processes()?;
                let processes = rows
                    .iter()
                    .map(|row| {
                        let state = process::probe(row);
                        json!({
                            "pid": row.pid,
                            "provider": row.provider.as_str(),
                            "port": row.port,
                            "cwd": row.cwd,
                            "owner_pid": row.owner_pid,
                            "owner_start": row.owner_start,
                            "host_id": row.host_id,
                            "owner_running": state.owner_running,
                            "process_alive": state.alive,
                            "command_matches": state.command_matches,
                            "process_start": state.process_start,
                            "start_matches": state.start_matches,
                            "command": state.command.unwrap_or_else(|| row.command.clone()),
                            "started_at": row.started_at,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "count": processes.len(),
                    "processes": processes,
                }))
            }
            "baton_fork" => {
                let thread = self.resolve_thread(argument_thread(arguments))?;
                self.require_thread_project(&thread, projects)?;
                let turn = arguments.get("turn").and_then(Value::as_i64);
                let title = arguments
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| match turn {
                        Some(turn) => format!("{} (fork at turn {turn})", thread.title),
                        None => format!("{} (fork)", thread.title),
                    });
                let native = arguments
                    .get("native")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut transcript_turn = turn;
                let mut transcript_cutoff = None;
                if native {
                    if transcript_turn.is_none() {
                        let cutoff = self.store.latest_fork_cutoff(&thread.id)?;
                        transcript_turn = Some(cutoff.turn);
                        transcript_cutoff = Some(cutoff);
                    }
                    if thread.current_provider == crate::types::ProviderId::OpenCode {
                        let last_message_turn = self.store.next_turn_number(&thread.id)? - 1;
                        if transcript_turn.unwrap_or(0) < last_message_turn {
                            anyhow::bail!(
                                "{} native fork keeps the whole session, but the source has messages after turn {}; omit native to fork a transcript",
                                thread.current_provider,
                                transcript_turn.unwrap_or(0)
                            );
                        }
                    }
                }
                let audit = if native || turn.is_some() {
                    Some(self.mutation_audit(
                        &thread.id,
                        crate::audit::AuditAction::ThreadFork,
                        &json!({
                            "source_thread_id": thread.id,
                            "title": title,
                            "through_turn": transcript_turn,
                            "native": native,
                        }),
                    )?)
                } else {
                    None
                };
                let native_session = if native {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    let scope = match turn {
                        Some(turn) => crate::provider_runtime::NativeForkScope::Through(turn),
                        None => match (thread.current_provider, transcript_cutoff.as_ref()) {
                            (crate::types::ProviderId::Codex, Some(cutoff)) => {
                                crate::provider_runtime::NativeForkScope::Latest {
                                    cutoff: cutoff.turn,
                                    identity: cutoff.identity.as_str(),
                                }
                            }
                            _ => crate::provider_runtime::NativeForkScope::Whole,
                        },
                    };
                    runtime.block_on(crate::provider_runtime::fork_native_session(
                        &self.store,
                        &self.home,
                        &thread,
                        scope,
                        crate::process::ProcessRecorder::disabled(),
                    ))?
                } else {
                    None
                };
                let forked = if native {
                    let audit = audit
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!("fork audit event was not built"))?;
                    let cutoff = match (turn, transcript_cutoff.as_ref()) {
                        (Some(turn), _) => crate::store::NativeForkCutoff::Turn(turn),
                        (None, Some(cutoff)) => crate::store::NativeForkCutoff::Resolved(cutoff),
                        (None, None) => {
                            anyhow::bail!("native fork cutoff was not resolved");
                        }
                    };
                    let result = self.store.fork_native_thread_at_cutoff_with_audit(
                        &thread.id,
                        &title,
                        cutoff,
                        thread.current_provider == crate::types::ProviderId::OpenCode,
                        audit,
                    );
                    match result {
                        Ok((forked, _)) => forked,
                        Err(error) => {
                            if let Some(fork) = native_session.as_ref() {
                                anyhow::bail!(
                                    "{} native fork {} was created, but the transcript fork failed: {error}",
                                    fork.provider,
                                    fork.native_session_id
                                );
                            }
                            return Err(error);
                        }
                    }
                } else if turn.is_some() {
                    let audit = audit
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!("fork audit event was not built"))?;
                    let (forked, _) = self
                        .store
                        .fork_thread_through_turn_with_audit(&thread.id, &title, turn, audit)?;
                    forked
                } else {
                    let build = |cutoff| {
                        self.mutation_audit(
                            &thread.id,
                            crate::audit::AuditAction::ThreadFork,
                            &json!({
                                "source_thread_id": thread.id,
                                "title": title,
                                "through_turn": cutoff,
                                "native": native,
                            }),
                        )
                    };
                    let (forked, cutoff, _) =
                        self.store.fork_thread_from_last_reply_with_audit_builder(
                            &thread.id, &title, build,
                        )?;
                    transcript_turn = Some(cutoff);
                    forked
                };
                if let Some(fork) = native_session.as_ref() {
                    crate::provider_runtime::copy_provider_session_binding(
                        &self.store,
                        &forked.id,
                        fork,
                    )?;
                }
                Ok(json!({
                    "schema_version": status::SCHEMA_VERSION,
                    "source_thread_id": thread.id,
                    "thread_id": forked.id,
                    "title": forked.title,
                    "cwd": forked.cwd,
                    "provider": forked.provider_key.as_str(),
                    "model": forked.current_model,
                    "through_turn": transcript_turn,
                    "native": native,
                    "native_session_provider": native_session
                        .as_ref()
                        .map(|fork| fork.provider.as_str()),
                    "native_session_id": native_session
                        .as_ref()
                        .map(|fork| fork.native_session_id.as_str()),
                }))
            }
            _ => anyhow::bail!("unknown baton tool {name}"),
        }
    }

    fn resolve_thread(&self, requested: Option<&str>) -> Result<ThreadRow> {
        match requested {
            Some(thread_id) => {
                if let Some(thread) = self.store.get_thread(thread_id)? {
                    return Ok(thread);
                }
                let matches = self
                    .store
                    .list_threads(None)?
                    .into_iter()
                    .filter(|thread| thread.id.starts_with(thread_id))
                    .collect::<Vec<_>>();
                match matches.len() {
                    0 => anyhow::bail!("Thread {thread_id} was not found."),
                    1 => Ok(matches.into_iter().next().unwrap()),
                    _ => anyhow::bail!(
                        "thread prefix {thread_id} is ambiguous; use a longer prefix or the full id"
                    ),
                }
            }
            None => self
                .store
                .list_threads_for_path(&self.cwd)?
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("no threads in {}", self.cwd.display())),
        }
    }

    fn status_for(&self, thread: &ThreadRow) -> Result<ThreadStatus> {
        let model =
            crate::provider_runtime::effective_thread_model(&self.store, &self.home, thread)?;
        let turn_records = self.store.list_turn_records(&thread.id)?;
        let turn_count = turn_records.len();
        let latest_turn = turn_records.into_iter().last().map(|turn| TurnStatus {
            turn: turn.turn,
            phase: turn.phase,
            started_at: turn.started_at,
            ended_at: turn.ended_at,
            error: turn.error,
            provider_turn_id: turn.provider_turn_id,
        });
        let cooldown_reset =
            crate::profile_cooldown::thread_cooldown_until(&self.store, &self.home, thread)?;
        let (last_error_class, usage_limit_reset_at) =
            status::failure_fields(latest_turn.as_ref(), cooldown_reset.as_deref());
        let usage_rows = self.store.list_usage(Some(&thread.id))?;
        let usage = if usage_rows.is_empty() {
            None
        } else {
            Some(format_usage_line(&sum_usage(&usage_rows)))
        };
        Ok(ThreadStatus {
            thread_id: thread.id.clone(),
            title: thread.title.clone(),
            provider: thread.provider_key.clone(),
            model,
            reasoning_effort: thread.reasoning_effort.clone(),
            permission_mode: thread.permission_mode,
            session_mode: thread.session_mode,
            goal: thread.goal.clone(),
            goal_status: thread.goal_status,
            goal_checks: thread.goal_checks,
            goal_last_check: thread.goal_last_check.clone(),
            latest_turn,
            last_error_class: last_error_class.map(str::to_string),
            usage_limit_reset_at,
            turn_count,
            queued: self.store.list_queued_messages(&thread.id)?,
            usage,
        })
    }
}

fn argument_thread(arguments: &Value) -> Option<&str> {
    arguments
        .get("thread")
        .and_then(Value::as_str)
        .filter(|thread| !thread.trim().is_empty())
}

/// Validate and canonicalize `--allow-project` roots once at startup.
pub fn canonical_projects(paths: impl IntoIterator<Item = PathBuf>) -> Result<Vec<String>> {
    paths
        .into_iter()
        .map(|path| {
            let canonical = path
                .canonicalize()
                .with_context(|| format!("--allow-project {}", path.display()))?;
            if !canonical.is_dir() {
                anyhow::bail!(
                    "--allow-project must be a directory: {}",
                    canonical.display()
                );
            }
            Ok(canonical.to_string_lossy().to_string())
        })
        .collect()
}

fn required_scope(name: &str, params: &Value) -> McpScope {
    match name {
        "baton_fork" | "baton_send" => McpScope::Operate,
        "baton_orchestration_settle" => McpScope::Admin,
        "baton_queue"
            if params
                .get("arguments")
                .and_then(|arguments| arguments.get("clear"))
                .and_then(Value::as_bool)
                .unwrap_or(false) =>
        {
            McpScope::Admin
        }
        _ => McpScope::Read,
    }
}

fn scope_allows(scope: Option<McpScope>, name: &str, params: &Value) -> bool {
    match scope {
        None => true,
        Some(scope) => scope >= required_scope(name, params),
    }
}

fn utc_day_start(now: chrono::DateTime<chrono::Utc>) -> String {
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid time")
        .and_utc()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn tool_content(value: &Value, is_error: bool) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }],
        "isError": is_error
    })
}

fn memory_json(memory: &crate::store::MemoryRow) -> Value {
    json!({
        "id": memory.id,
        "scope": memory.scope,
        "cwd": memory.cwd,
        "text": memory.text,
        "created_at": memory.created_at,
        "updated_at": memory.updated_at,
    })
}

fn turn_json(turn: &TurnRow) -> Value {
    let open = !turn.phase.is_terminal();
    json!({
        "schema_version": status::SCHEMA_VERSION,
        "turn": turn.turn,
        "phase": turn.phase.as_str(),
        "open": open,
        "stale_hint": if open { Some(status::STALE_HINT) } else { None },
        "provider": turn.provider.as_str(),
        "model": turn.model,
        "started_at": turn.started_at,
        "ended_at": turn.ended_at,
        "provider_turn_id": turn.provider_turn_id,
        "error": turn.error,
    })
}

fn message_json(message: &MessageRow) -> Value {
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

fn thread_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "thread": { "type": "string", "description": "Thread id or unique prefix. Omit for the newest thread in the server cwd." }
        },
        "additionalProperties": false
    })
}

fn child_permission_flag(mode: crate::types::PermissionMode) -> Option<&'static str> {
    match mode {
        crate::types::PermissionMode::Default => None,
        crate::types::PermissionMode::AcceptEdits => Some("--full-auto"),
        crate::types::PermissionMode::Plan => Some("--plan"),
        crate::types::PermissionMode::BypassPermissions => Some("--dangerously-skip-permissions"),
    }
}

/// A detached child that fails before it inserts its run row must still leave
/// a terminal run, or every waiter would report `starting` until its timeout.
/// A child that already created a running row is settled failed here too;
/// a row the child already settled is left alone.
fn record_failed_async_run(
    home: &Path,
    run_id: &str,
    child_pid: u32,
    goal: &str,
    provider: crate::types::ProviderId,
    model: &str,
    status: std::process::ExitStatus,
) -> Result<()> {
    let database = home.join("baton.sqlite");
    let store = BatonStore::open(&database)?;
    let existing = store
        .find_orchestration_runs(run_id)?
        .into_iter()
        .find(|run| run.id == run_id);
    let environment = crate::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into());
    let summary = format!("orchestration process {status}");
    let payload = json!({
        "run_id": run_id,
        "goal": goal,
        "exit": status.to_string(),
    });
    let settle = crate::audit::event_with_result(
        crate::audit::MCP_STDIO_ACTOR,
        &environment,
        Some(run_id),
        None,
        crate::audit::AuditAction::OrchestrationSettle,
        &payload,
        "failed",
    )?;
    match existing {
        Some(run) if run.status != "running" => Ok(()),
        Some(run) if run.owner_pid != Some(child_pid) => Ok(()),
        Some(_) => {
            store.settle_orchestration_run_with_audit(
                run_id,
                crate::store::RunVerdict::Failed,
                false,
                &settle,
            )?;
            Ok(())
        }
        None => {
            let start = crate::audit::event_with_result(
                crate::audit::MCP_STDIO_ACTOR,
                &environment,
                Some(run_id),
                None,
                crate::audit::AuditAction::OrchestrationStart,
                &payload,
                "failed",
            )?;
            store.create_orchestration_run_owned_with_audit(
                &NewOrchestrationRun::new(
                    run_id,
                    goal,
                    provider,
                    model,
                    Some(&summary),
                    r#"{"summary":"orchestration process failed","tasks":[]}"#,
                    false,
                ),
                Some(child_pid),
                None,
                &start,
            )?;
            store.settle_orchestration_run_with_audit(
                run_id,
                crate::store::RunVerdict::Failed,
                true,
                &settle,
            )?;
            Ok(())
        }
    }
}

fn tool_descriptors(access: McpAccess) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "baton_status",
            "description": "Read one thread's provider, model, permission mode, goal, latest turn phase, error class, usage-limit reset, queue, usage, and stale-turn warning.",
            "inputSchema": thread_schema(),
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_wait",
            "description": "Wait up to a bounded timeout until a thread's latest turn reaches a terminal phase, then return the status and whether it settled. It polls inside the call and never registers a background wake, so a timed-out wait must be retried after a restart.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "Thread id or unique prefix." },
                    "timeout_seconds": { "type": "number", "description": "Maximum wait in seconds, 1 to 600. Defaults to 60." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_threads",
            "description": "List durable threads for the server cwd, or every thread with all=true. Set archived=true to list only archived threads, each marked with archived_at.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "all": { "type": "boolean", "description": "List threads across every project." },
                    "archived": { "type": "boolean", "description": "List only archived threads and mark each with archived_at." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_turns",
            "description": "List durable turn phases for a thread, including provider turn ids, timestamps, and errors.",
            "inputSchema": thread_schema(),
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_agents",
            "description": "List the subagent calls recorded for a thread, with turn, provider, call id, name, configured effort when known, detail, and status.",
            "inputSchema": thread_schema(),
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_activity",
            "description": "Inspect every turn's provider, model, phase, tool calls, diff presence, and usage. Imported message-only turns are marked imported.",
            "inputSchema": thread_schema(),
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_memories",
            "description": "List governed project and global memories. Defaults to the server cwd's project; all lists every scope.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "Thread id or unique prefix; its cwd selects the project." },
                    "cwd": { "type": "string", "description": "Project cwd to look up. Defaults to the thread or the server cwd." },
                    "all": { "type": "boolean", "description": "List every memory across projects." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_queue",
            "description": "List a thread's durable queued follow-ups. Set clear=true to remove them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "Thread id or unique prefix." },
                    "clear": { "type": "boolean", "description": "Remove every queued follow-up." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "baton_send",
            "description": "Queue a follow-up message for a thread. It waits in the durable queue and runs after the current turn; with no turn running it waits until the next turn. With wait=true the call returns only when the queue drained and the latest turn settled, or at the timeout.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "Thread id or unique prefix. Omit for the newest thread in the server cwd." },
                    "text": { "type": "string", "description": "Follow-up text to queue. It is not sent until the current turn finishes." },
                    "wait": { "type": "boolean", "description": "Block until the queued text has left the queue and the latest turn is terminal, or the timeout. Defaults to false." },
                    "timeout_seconds": { "type": "number", "description": "Wait bound in seconds, 1 to 600. Defaults to 60." }
                },
                "required": ["text"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        }),
        json!({
            "name": "baton_messages",
            "description": "Read a page of stored conversation rows for a thread, including user, assistant, tool, and diff rows. Returns the newest page by default (oldest first within the page); pass before=<oldest id from the previous page> to page back through earlier stored history. Use this instead of reading provider transcript files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "Thread id or unique prefix." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 },
                    "before": { "type": "integer", "minimum": 1, "description": "Message id cursor. Return messages older than this id." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_search",
            "description": "Search conversation text and thread titles in the server cwd, or every project with all=true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Case-insensitive substring to search for." },
                    "all": { "type": "boolean", "description": "Search every project instead of the server cwd." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 }
                },
                "required": ["query"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_latest_diff",
            "description": "Read the newest stored turn diff for a thread.",
            "inputSchema": thread_schema(),
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_doctor",
            "description": "Check provider binaries, effective models/auth/modes, config files, database size, thread count, and tracked provider process health.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        }),
        json!({
            "name": "baton_processes",
            "description": "List provider server processes tracked by baton, with process, owner, command-line, and process-start verification state.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_orchestration_runs",
            "description": "List durable orchestration runs with status, coordinator, task counts, and timestamps. Archived runs require all=true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 10 },
                    "all": { "type": "boolean", "description": "Include archived runs." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_orchestration_report",
            "description": "Read one orchestration run's plan, worker tasks, commits, worktree paths, PR links, text, and errors.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run": { "type": "string", "description": "Run id or unique prefix." }
                },
                "required": ["run"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_orchestration_wait",
            "description": "Wait up to a bounded timeout until a durable orchestration run leaves running status, then return its status and, when settled, its report. Read-only. Stdio handles one request at a time, so this call blocks other stdio tools until it returns; over HTTP it runs outside the shared server lock, so other tools keep answering.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run": { "type": "string", "description": "Run id or unique prefix." },
                    "timeout_seconds": { "type": "number", "description": "Maximum wait in seconds, greater than 0, capped at 600. Defaults to 60." }
                },
                "required": ["run"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "baton_orchestration_start",
            "description": format!(
                "Start a durable orchestration run from a goal. Stdio only. Requires confirm=true. Uses roles.json for coordinator, implementor, and reviewer settings; provider, model, and effort fields are ignored. Goal is limited to {} bytes. By default this waits for the settled report and blocks other stdio tools until it returns; async=true returns a run id immediately and a detached baton process continues the run, which baton_orchestration_wait observes. timeout_seconds bounds the synchronous wait only. A retry starts a distinct run because there is no idempotency key, and the plan-file check does not protect against a concurrent local writer that swaps the file after validation.",
                orchestrate::MAX_ORCHESTRATION_GOAL_BYTES
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal": { "type": "string", "description": format!("Goal for the run, at most {} bytes.", orchestrate::MAX_ORCHESTRATION_GOAL_BYTES) },
                    "cwd": { "type": "string", "description": "Repository path inside the server working directory. Defaults to the server cwd." },
                    "max_tasks": { "type": "integer", "minimum": 1, "maximum": 16, "default": 4 },
                    "plan_file": { "type": "string", "description": "Existing regular plan file under cwd." },
                    "confirm": { "type": "boolean", "description": "Must be true." },
                    "async": { "type": "boolean", "default": false, "description": "Return a run id before the run settles and leave a detached process running it." },
                    "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 600 }
                },
                "required": ["goal", "confirm"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true }
        }),
        json!({
            "name": "baton_orchestration_settle",
            "description": "Settle a running orchestration run with a verdict. A completed verdict is accepted only when every task completed and no turn is open; other verdicts close open tasks and turns. Mutations are audited.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run": { "type": "string", "description": "Run id or unique prefix." },
                    "status": {
                        "type": "string",
                        "enum": ["completed", "partial", "failed", "cancelled", "needs_review", "needs_input"],
                        "description": "Verdict to record."
                    },
                    "force": { "type": "boolean", "description": "Settle even when a live owner still holds the run." }
                },
                "required": ["run", "status"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true }
        }),
        json!({
            "name": "baton_fork",
            "description": "Create a new thread through the latest answered turn, or through an explicit terminal turn. The source thread is unchanged.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "Source thread id or unique prefix. Omit for the newest thread in the server cwd." },
                    "title": { "type": "string", "description": "Title for the new thread." },
                    "turn": { "type": "integer", "minimum": 1, "description": "Use this terminal turn instead of the latest answered turn." },
                    "native": { "type": "boolean", "description": "Fork the provider's native session when supported (Codex and OpenCode)." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        }),
    ];
    if access == McpAccess::ReadOnly {
        tools.retain(|tool| {
            tool["name"] != "baton_fork"
                && tool["name"] != "baton_send"
                && tool["name"] != "baton_orchestration_settle"
                && tool["name"] != "baton_orchestration_start"
        });
        if let Some(queue) = tools.iter_mut().find(|tool| tool["name"] == "baton_queue") {
            queue["description"] = json!(
                "List a thread's durable queued follow-ups. This server is read-only, so clear is refused."
            );
            queue["inputSchema"]["properties"]["clear"] = json!({
                "type": "boolean",
                "description": "Refused because this server is read-only."
            });
        }
    }
    tools
}

const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
const MAX_HTTP_SESSION_ID_BYTES: usize = 128;
const MAX_HTTP_SESSIONS: usize = 1024;
const MCP_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MCP_STREAM_KEEPALIVE: Duration = Duration::from_secs(15);

type HttpSessions = Arc<Mutex<HashMap<String, Instant>>>;

const MAX_SECRET_FILE_BYTES: u64 = 1024 * 1024;

fn read_regular_file(path: &Path, label: &str, private: bool) -> Result<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("read {label} file {}", path.display()))?;
    if metadata.file_type().is_symlink() {
        anyhow::bail!("{label} file cannot be a symlink");
    }
    if !metadata.is_file() {
        anyhow::bail!("{label} file must be a regular file");
    }
    if metadata.len() > MAX_SECRET_FILE_BYTES {
        anyhow::bail!("{label} file is larger than 1 MiB");
    }
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            anyhow::bail!("{label} file must be mode 0600");
        }
    }
    std::fs::read(path).with_context(|| format!("read {label} file {}", path.display()))
}

/// Load the bearer token from a private regular file. The token is a static
/// credential; revocation is replacing the file and restarting the server.
pub fn read_token_file(path: &Path) -> Result<String> {
    let text = String::from_utf8(read_regular_file(path, "token", true)?)
        .with_context(|| format!("token file {} is not UTF-8", path.display()))?;
    validate_token(&text)
}

fn validate_token(value: &str) -> Result<String> {
    let token = value.trim();
    if !(32..=512).contains(&token.len()) {
        anyhow::bail!("token must be 32 to 512 characters");
    }
    if token
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        anyhow::bail!("token cannot contain whitespace or control characters");
    }
    Ok(token.to_string())
}

const MAX_TOKEN_REGISTRY_TOKENS: usize = 64;
const MAX_TOKEN_REGISTRY_BYTES: u64 = 256 * 1024;

/// One registry entry. The secret is never stored: the registry keeps the
/// SHA-256 of each token, so the file is not itself a credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenGrant {
    pub label: String,
    pub scope: McpScope,
    /// Canonical project roots; empty allows every project.
    pub projects: Vec<String>,
    digest: [u8; 32],
}

impl TokenGrant {
    /// A grant derived from a validated OAuth access token with no project
    /// restriction; the token's scope already bounds what it can call.
    pub fn oauth(label: impl Into<String>, scope: McpScope) -> Self {
        Self {
            label: label.into(),
            scope,
            projects: Vec::new(),
            digest: [0u8; 32],
        }
    }
}

#[derive(Debug, Deserialize)]
struct TokenRegistryFile {
    tokens: Vec<TokenRegistryEntry>,
}

#[derive(Debug, Deserialize)]
struct TokenRegistryEntry {
    label: String,
    sha256: String,
    scope: Option<String>,
    #[serde(default)]
    projects: Vec<PathBuf>,
}

/// Several named tokens for one HTTP server, each with its own scope and
/// project allowlist. Removing a token and sending SIGHUP revokes it.
#[derive(Clone, Debug, Default)]
pub struct TokenRegistry {
    grants: Vec<TokenGrant>,
}

impl TokenRegistry {
    pub fn read(path: &Path) -> Result<Self> {
        let raw = read_regular_file(path, "token registry", true)?;
        if raw.len() as u64 > MAX_TOKEN_REGISTRY_BYTES {
            bail!("token registry is larger than 256 KiB");
        }
        let parsed: TokenRegistryFile = serde_json::from_slice(&raw)
            .with_context(|| format!("token registry {} is not valid JSON", path.display()))?;
        if parsed.tokens.is_empty() {
            bail!("token registry needs at least one token");
        }
        if parsed.tokens.len() > MAX_TOKEN_REGISTRY_TOKENS {
            bail!("token registry holds at most {MAX_TOKEN_REGISTRY_TOKENS} tokens");
        }
        let mut grants = Vec::with_capacity(parsed.tokens.len());
        let mut labels = BTreeSet::new();
        let mut digests = BTreeSet::new();
        for entry in parsed.tokens {
            let label = entry.label.trim().to_string();
            if label.is_empty() || label.len() > 64 || label.chars().any(char::is_control) {
                bail!("token registry label must be 1 to 64 printable characters");
            }
            if !labels.insert(label.clone()) {
                bail!("token registry repeats label {label}");
            }
            let digest = parse_token_digest(&entry.sha256)?;
            if !digests.insert(digest) {
                bail!("token registry repeats a token digest");
            }
            let scope = entry
                .scope
                .as_deref()
                .and_then(McpScope::parse)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "token registry entry {label} needs scope read, operate, or admin"
                    )
                })?;
            let projects = if entry.projects.is_empty() {
                Vec::new()
            } else {
                canonical_projects(entry.projects)?
            };
            grants.push(TokenGrant {
                label,
                scope,
                projects,
                digest,
            });
        }
        Ok(Self { grants })
    }

    /// Returns the grant whose digest matches, without leaking which entry
    /// matched through an early exit.
    pub fn authorize(&self, token: &str) -> Option<TokenGrant> {
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let mut found = None;
        for grant in &self.grants {
            if constant_time_eq(&digest, &grant.digest) {
                found = Some(grant.clone());
            }
        }
        found
    }

    pub fn len(&self) -> usize {
        self.grants.len()
    }

    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }
}

fn parse_token_digest(raw: &str) -> Result<[u8; 32]> {
    let text = raw.trim();
    if text.len() != 64 || !text.chars().all(|value| value.is_ascii_hexdigit()) {
        bail!("token registry sha256 must be 64 hex characters");
    }
    let mut digest = [0u8; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| anyhow::anyhow!("token registry sha256 is not valid hex"))?;
    }
    Ok(digest)
}

/// Where the MCP HTTP bearer token lives. A file is the portable default; a
/// keychain account avoids a plaintext token on disk.
#[derive(Debug, Clone)]
pub enum TokenSource {
    File(PathBuf),
    Keychain {
        keychain: crate::keychain::Keychain,
        account: String,
    },
}

impl TokenSource {
    pub fn read(&self) -> Result<String> {
        match self {
            Self::File(path) => read_token_file(path),
            Self::Keychain { keychain, account } => {
                let token = keychain
                    .load(account)?
                    .ok_or_else(|| anyhow::anyhow!("no MCP token in keychain account {account}"))?;
                validate_token(&token)
            }
        }
    }
}

/// Load a PEM certificate chain and a private PKCS#8 key for HTTPS.
pub fn read_tls_identity(cert_path: &Path, key_path: &Path) -> Result<native_tls::Identity> {
    let cert = read_regular_file(cert_path, "TLS certificate", false)?;
    let key = read_regular_file(key_path, "TLS key", true)?;
    native_tls::Identity::from_pkcs8(&cert, &key).context("load the TLS certificate and key")
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn check_http_bind(addr: std::net::IpAddr, trusted_overlay: bool, encrypted: bool) -> Result<()> {
    if !addr.is_loopback() && !trusted_overlay && !encrypted {
        anyhow::bail!("--http outside loopback needs --tls-cert or --trusted-overlay");
    }
    Ok(())
}

/// The HTTP credential source: one token or a registry of scoped tokens.
pub enum HttpAuth {
    Single(TokenSource),
    Registry(PathBuf),
    OAuth {
        issuers: Vec<String>,
        resource: String,
    },
}

impl HttpAuth {
    fn load(&self) -> Result<AuthSnapshot> {
        match self {
            Self::Single(source) => Ok(AuthSnapshot::Single(source.read()?)),
            Self::Registry(path) => {
                Ok(AuthSnapshot::Registry(Arc::new(TokenRegistry::read(path)?)))
            }
            Self::OAuth { issuers, resource } => Ok(AuthSnapshot::OAuth(Arc::new(
                crate::mcp_oauth::OAuthValidator::discover(issuers, resource)?,
            ))),
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Single(_) => "bearer token",
            Self::Registry(_) => "token registry",
            Self::OAuth { .. } => "OAuth issuers",
        }
    }
}

pub fn run_http(
    server: McpServer,
    addr: &str,
    auth_source: HttpAuth,
    trusted_overlay: bool,
    tls: Option<(&Path, &Path)>,
) -> Result<()> {
    let shutdown = Arc::new(AtomicBool::new(false));
    let server = server.with_http().with_shutdown(shutdown.clone());
    let auth = Arc::new(RwLock::new(auth_source.load()?));
    let tls_acceptor = tls
        .map(|(cert_path, key_path)| {
            let identity = read_tls_identity(cert_path, key_path)?;
            native_tls::TlsAcceptor::new(identity)
                .context("build the TLS acceptor")
                .map(tokio_native_tls::TlsAcceptor::from)
        })
        .transpose()?;
    let encrypted = tls_acceptor.is_some();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("build the MCP HTTP runtime")?;
    runtime.block_on(async move {
        let mut addresses = tokio::net::lookup_host(addr)
            .await
            .with_context(|| format!("--http needs a resolvable host:port, got {addr}"))?;
        let addr = addresses
            .next()
            .ok_or_else(|| anyhow::anyhow!("--http resolved to no address"))?;
        check_http_bind(addr.ip(), trusted_overlay, encrypted)?;
        if !addr.ip().is_loopback() && !encrypted {
            eprintln!(
                "baton: MCP HTTP on {addr} uses a static bearer token without TLS; use it only on a trusted overlay"
            );
        }
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind MCP HTTP on {addr}"))?;
        let local = listener.local_addr()?;
        let scheme = if encrypted { "https" } else { "http" };
        eprintln!("baton: MCP HTTP listening on {scheme}://{local}");
        let server = Arc::new(Mutex::new(server));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        #[cfg(unix)]
        let mut reload =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
                .context("listen for SIGHUP")?;
        loop {
            let reload_signal = async {
                #[cfg(unix)]
                {
                    reload.recv().await;
                }
                #[cfg(not(unix))]
                {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    shutdown.store(true, Ordering::Relaxed);
                    break;
                }
                _ = reload_signal => {
                    match auth_source.load() {
                        Ok(next) => {
                            *auth.write().expect("MCP auth lock poisoned") = next;
                            eprintln!("baton: reloaded the MCP {}", auth_source.label());
                        }
                        Err(error) => eprintln!(
                            "baton: MCP {} reload failed: {error}; keeping the current set",
                            auth_source.label()
                        ),
                    }
                }
                accepted = listener.accept() => {
                    let (stream, _) = accepted.context("accept MCP HTTP connection")?;
                    let server = server.clone();
                    let auth = auth
                        .read()
                        .expect("MCP auth lock poisoned")
                        .clone();
                    let tls_acceptor = tls_acceptor.clone();
                    let sessions = sessions.clone();
                    tokio::spawn(async move {
                        let result = match tls_acceptor {
                            Some(acceptor) => match acceptor.accept(stream).await {
                                Ok(stream) => {
                                    serve_http_connection(stream, server, auth, sessions).await
                                }
                                Err(error) => Err(anyhow::Error::new(error)
                                    .context("MCP TLS handshake")),
                            },
                            None => serve_http_connection(stream, server, auth, sessions).await,
                        };
                        if let Err(error) = result {
                            eprintln!("baton: MCP HTTP connection: {error}");
                        }
                    });
                }
            }
        }
        Ok(())
    })
}

fn is_http_wait_call(frame: &Value) -> bool {
    frame.get("method").and_then(Value::as_str) == Some("tools/call")
        && frame.get("id").is_some()
        && frame.pointer("/params/name").and_then(Value::as_str) == Some("baton_orchestration_wait")
}

/// A blocking wait over HTTP runs on a worker thread with its own read-only
/// store handle, so the shared server mutex is free for every other tool.
async fn handle_http_wait(
    server: &Arc<Mutex<McpServer>>,
    frame: Value,
    grant: Option<&TokenGrant>,
) -> Result<Option<Value>> {
    let id = frame.get("id").cloned().unwrap_or(Value::Null);
    let params = frame.get("params").cloned().unwrap_or(Value::Null);
    let (store_path, cwd, refusal, shutdown, waits) = {
        let guard = server
            .lock()
            .map_err(|_| anyhow::anyhow!("MCP server lock poisoned"))?;
        (
            guard.store_path.clone(),
            guard.cwd.clone(),
            guard.refusal_reason(&params, guard.effective_scope(grant)),
            guard.shutdown.clone(),
            guard.http_waits.clone(),
        )
    };
    if let Some(reason) = refusal {
        return Ok(Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32003, "message": reason }
        })));
    }
    const MAX_HTTP_WAITS: usize = 16;
    if waits.fetch_add(1, Ordering::AcqRel) >= MAX_HTTP_WAITS {
        waits.fetch_sub(1, Ordering::AcqRel);
        return Ok(Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": tool_content(
                &json!({ "error": "too many concurrent orchestration waits" }),
                true
            )
        })));
    }
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let value = tokio::task::spawn_blocking(move || {
        struct WaitGuard(Arc<AtomicUsize>);
        impl Drop for WaitGuard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let _guard = WaitGuard(waits);
        let store = BatonStore::open_read_only(&store_path)?;
        wait_orchestration(&store, &cwd, &arguments, Some(&shutdown))
    })
    .await
    .map_err(|error| anyhow::anyhow!("MCP HTTP wait task failed: {error}"))?;
    Ok(Some(match value {
        Ok(value) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": tool_content(&value, false)
        }),
        Err(error) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": tool_content(&json!({ "error": error.to_string() }), true)
        }),
    }))
}

/// A per-connection snapshot of the HTTP credentials. A SIGHUP replacement
/// applies to new connections; an in-flight request keeps the set it started
/// with.
#[derive(Clone, Debug)]
enum AuthSnapshot {
    Single(String),
    Registry(Arc<TokenRegistry>),
    OAuth(Arc<crate::mcp_oauth::OAuthValidator>),
}

enum Authorized {
    Single,
    Grant(TokenGrant),
}

impl AuthSnapshot {
    async fn authorize(&self, header: Option<&str>) -> Option<Authorized> {
        match self {
            Self::Single(token) => bearer_authorized(header, token).then_some(Authorized::Single),
            Self::Registry(registry) => {
                let token = bearer_value(header)?;
                registry.authorize(token).map(Authorized::Grant)
            }
            Self::OAuth(validator) => {
                let token = bearer_value(header)?;
                validator.validate(token).await.ok().map(Authorized::Grant)
            }
        }
    }
}

/// The 401 challenge. An OAuth resource names its RFC 9728 metadata document
/// so a client can discover the authorization server without configuration.
fn unauthorized_challenge(auth: &AuthSnapshot) -> String {
    match auth {
        AuthSnapshot::OAuth(validator) => format!(
            "WWW-Authenticate: Bearer resource_metadata=\"{}\", scope=\"read operate admin\"",
            validator.metadata_url()
        ),
        _ => "WWW-Authenticate: Bearer".to_string(),
    }
}

async fn serve_http_connection<S>(
    stream: S,
    server: Arc<Mutex<McpServer>>,
    auth: AuthSnapshot,
    sessions: HttpSessions,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    let mut request_line = String::new();
    let read = reader
        .read_line(&mut request_line)
        .await
        .context("read MCP HTTP request line")?;
    if read == 0 {
        return Ok(());
    }
    if request_line.len() > 8192 {
        return write_http_response(
            &mut write,
            "431 Request Header Fields Too Large",
            "application/json",
            json!({"error": "request line too large"})
                .to_string()
                .as_bytes(),
        )
        .await;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();
    if parts.next().is_none() {
        return write_http_response(
            &mut write,
            "400 Bad Request",
            "application/json",
            json!({"error": "malformed request line"})
                .to_string()
                .as_bytes(),
        )
        .await;
    }

    let mut content_length = None;
    let mut authorization = None;
    let mut mcp_session = None;
    let mut accept = None;
    let mut expect_continue = false;
    let mut header_bytes = 0usize;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .context("read MCP HTTP header")?;
        if read == 0 {
            return write_http_response(
                &mut write,
                "400 Bad Request",
                "application/json",
                json!({"error": "request ended in headers"})
                    .to_string()
                    .as_bytes(),
            )
            .await;
        }
        header_bytes += read;
        if header_bytes > MAX_HTTP_HEADER_BYTES {
            return write_http_response(
                &mut write,
                "431 Request Header Fields Too Large",
                "application/json",
                json!({"error": "headers too large"}).to_string().as_bytes(),
            )
            .await;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return write_http_response(
                &mut write,
                "400 Bad Request",
                "application/json",
                json!({"error": "malformed header"}).to_string().as_bytes(),
            )
            .await;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => {
                let Ok(length) = value.trim().parse::<usize>() else {
                    return write_http_response(
                        &mut write,
                        "400 Bad Request",
                        "application/json",
                        json!({"error": "content-length must be a number"})
                            .to_string()
                            .as_bytes(),
                    )
                    .await;
                };
                content_length = Some(length);
            }
            "authorization" => authorization = Some(value.trim().to_string()),
            "mcp-session-id" => mcp_session = Some(value.trim().to_string()),
            "accept" => accept = Some(value.trim().to_string()),
            "expect" => expect_continue = value.trim().eq_ignore_ascii_case("100-continue"),
            _ => {}
        }
    }

    if method == "GET" && path == "/mcp" {
        if auth.authorize(authorization.as_deref()).await.is_none() {
            let body = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32001, "message": "unauthorized" }
            })
            .to_string();
            let header = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\nConnection: close\r\n\r\n",
                body.len(),
                unauthorized_challenge(&auth)
            );
            write.write_all(header.as_bytes()).await?;
            write.write_all(body.as_bytes()).await?;
            write.flush().await?;
            return Ok(());
        }
        if let Some(session) = mcp_session.as_deref() {
            if !valid_http_session_id(session) {
                return write_http_response(
                    &mut write,
                    "400 Bad Request",
                    "application/json",
                    json!({"error": "invalid Mcp-Session-Id"})
                        .to_string()
                        .as_bytes(),
                )
                .await;
            }
        }
        write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n: connected\r\n\r\n",
            )
            .await?;
        write.flush().await?;
        let shutdown = server
            .lock()
            .map_err(|_| anyhow::anyhow!("MCP server lock poisoned"))?
            .shutdown
            .clone();
        let mut check = tokio::time::interval(Duration::from_millis(250));
        let mut keepalive = tokio::time::interval(MCP_STREAM_KEEPALIVE);
        keepalive.tick().await;
        loop {
            tokio::select! {
                _ = check.tick() => {
                    if shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                }
                _ = keepalive.tick() => {
                    if write.write_all(b": keep-alive\r\n\r\n").await.is_err() {
                        break;
                    }
                    if write.flush().await.is_err() {
                        break;
                    }
                }
            }
        }
        return Ok(());
    }
    if method == "GET" && path == "/health" {
        return write_http_response(
            &mut write,
            "200 OK",
            "application/json",
            json!({"ok": true, "server": "baton", "version": env!("CARGO_PKG_VERSION")})
                .to_string()
                .as_bytes(),
        )
        .await;
    }
    let path_only = path.split('?').next().unwrap_or(path);
    if method == "GET"
        && matches!(
            path_only,
            "/.well-known/oauth-protected-resource" | "/.well-known/oauth-protected-resource/mcp"
        )
    {
        if let AuthSnapshot::OAuth(validator) = &auth {
            return write_http_response(
                &mut write,
                "200 OK",
                "application/json",
                validator.metadata().to_string().as_bytes(),
            )
            .await;
        }
    }
    if path != "/mcp" {
        return write_http_response(
            &mut write,
            "404 Not Found",
            "application/json",
            json!({"error": "not found"}).to_string().as_bytes(),
        )
        .await;
    }
    if method != "POST" && method != "DELETE" {
        return write_http_response(
            &mut write,
            "405 Method Not Allowed",
            "application/json",
            json!({"error": "use POST or DELETE /mcp"})
                .to_string()
                .as_bytes(),
        )
        .await;
    }

    let Some(authorized) = auth.authorize(authorization.as_deref()).await else {
        // Drain a bounded body before closing so the client reads the 401
        // instead of a connection reset.
        if let Some(length) = content_length.filter(|length| *length <= MAX_HTTP_BODY_BYTES) {
            let mut discard = vec![0u8; length];
            let _ = reader.read_exact(&mut discard).await;
        }
        let body = json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": { "code": -32001, "message": "unauthorized" }
        })
        .to_string();
        let header = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\nConnection: close\r\n\r\n",
            body.len(),
            unauthorized_challenge(&auth)
        );
        write.write_all(header.as_bytes()).await?;
        write.write_all(body.as_bytes()).await?;
        write.flush().await?;
        return Ok(());
    };
    let grant = match authorized {
        Authorized::Single => None,
        Authorized::Grant(grant) => Some(grant),
    };

    if let Some(session) = mcp_session.as_deref() {
        if !valid_http_session_id(session) {
            return write_http_response(
                &mut write,
                "400 Bad Request",
                "application/json",
                json!({"error": "invalid Mcp-Session-Id"})
                    .to_string()
                    .as_bytes(),
            )
            .await;
        }
    }
    if method == "DELETE" {
        let Some(session) = mcp_session.as_deref() else {
            return write_http_response(
                &mut write,
                "400 Bad Request",
                "application/json",
                json!({"error": "Mcp-Session-Id is required"})
                    .to_string()
                    .as_bytes(),
            )
            .await;
        };
        let removed =
            remove_live_session(&sessions, session, Instant::now, MCP_SESSION_IDLE_TIMEOUT)?;
        if !removed {
            return write_http_response(
                &mut write,
                "404 Not Found",
                "application/json",
                json!({"error": "unknown Mcp-Session-Id"})
                    .to_string()
                    .as_bytes(),
            )
            .await;
        }
        return write_http_response(&mut write, "204 No Content", "application/json", b"").await;
    }

    let Some(content_length) = content_length else {
        return write_http_response(
            &mut write,
            "411 Length Required",
            "application/json",
            json!({"error": "content-length is required"})
                .to_string()
                .as_bytes(),
        )
        .await;
    };
    if content_length > MAX_HTTP_BODY_BYTES {
        return write_http_response(
            &mut write,
            "413 Payload Too Large",
            "application/json",
            json!({"error": "body too large"}).to_string().as_bytes(),
        )
        .await;
    }
    if expect_continue {
        write.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
        write.flush().await?;
    }
    let mut body = vec![0u8; content_length];
    reader
        .read_exact(&mut body)
        .await
        .context("read MCP HTTP body")?;
    let frame: Value = match serde_json::from_slice(&body) {
        Ok(frame) => frame,
        Err(error) => {
            return write_http_response(
                &mut write,
                "400 Bad Request",
                "application/json",
                json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {error}") }
                })
                .to_string()
                .as_bytes(),
            )
            .await
        }
    };
    let is_initialize = frame.get("method").and_then(Value::as_str) == Some("initialize");
    if !is_initialize {
        let Some(session) = mcp_session.as_deref() else {
            return write_http_response(
                &mut write,
                "400 Bad Request",
                "application/json",
                json!({"error": "Mcp-Session-Id is required"})
                    .to_string()
                    .as_bytes(),
            )
            .await;
        };
        let live = session_is_live(&sessions, session, Instant::now, MCP_SESSION_IDLE_TIMEOUT)?;
        if !live {
            return write_http_response(
                &mut write,
                "404 Not Found",
                "application/json",
                json!({"error": "unknown Mcp-Session-Id"})
                    .to_string()
                    .as_bytes(),
            )
            .await;
        }
    }
    let format = HttpFormat::negotiate(accept.as_deref());
    let response = if is_http_wait_call(&frame) {
        handle_http_wait(&server, frame, grant.as_ref()).await?
    } else {
        let server = server.clone();
        let grant = grant.clone();
        tokio::task::spawn_blocking(move || {
            let guard = server
                .lock()
                .map_err(|_| anyhow::anyhow!("MCP server lock poisoned"))?;
            Ok::<Option<Value>, anyhow::Error>(guard.handle_with(frame, grant.as_ref()))
        })
        .await
        .map_err(|error| anyhow::anyhow!("MCP request task failed: {error}"))??
    };
    match response {
        Some(response) => {
            let session = if is_initialize && response.get("error").is_none() {
                let session = uuid::Uuid::new_v4().to_string();
                if !insert_http_session(
                    &sessions,
                    &session,
                    Instant::now,
                    MCP_SESSION_IDLE_TIMEOUT,
                )? {
                    return write_http_response(
                        &mut write,
                        "503 Service Unavailable",
                        "application/json",
                        json!({"error": "too many MCP sessions"})
                            .to_string()
                            .as_bytes(),
                    )
                    .await;
                }
                Some(session)
            } else {
                None
            };
            let payload = serde_json::to_string(&response)?;
            write_http_response_with_session(
                &mut write,
                "200 OK",
                format.content_type(),
                &format.body(&payload),
                session.as_deref(),
            )
            .await
        }
        None => write_http_response(&mut write, "202 Accepted", "application/json", b"").await,
    }
}

/// What the client asked to receive. A single JSON-RPC response is framed as a
/// JSON body by default, or as one `event: message` frame when the client
/// accepts an event stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpFormat {
    Json,
    EventStream,
}

impl HttpFormat {
    fn negotiate(accept: Option<&str>) -> Self {
        let Some(accept) = accept else {
            return Self::Json;
        };
        let accepts = accept.split(',').any(|entry| {
            entry
                .split(';')
                .next()
                .map(str::trim)
                .is_some_and(|value| value.eq_ignore_ascii_case("text/event-stream"))
        });
        if accepts {
            Self::EventStream
        } else {
            Self::Json
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Json => "application/json",
            Self::EventStream => "text/event-stream",
        }
    }

    fn body(self, payload: &str) -> Vec<u8> {
        match self {
            Self::Json => payload.as_bytes().to_vec(),
            Self::EventStream => {
                let mut body = String::from("event: message\n");
                for line in payload.lines() {
                    body.push_str("data: ");
                    body.push_str(line);
                    body.push('\n');
                }
                body.push('\n');
                body.into_bytes()
            }
        }
    }
}

fn bearer_value(authorization: Option<&str>) -> Option<&str> {
    let provided = authorization
        .and_then(|header| header.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, value)| value.trim())
        .unwrap_or_default();
    (!provided.is_empty()).then_some(provided)
}

fn bearer_authorized(authorization: Option<&str>, token: &str) -> bool {
    bearer_value(authorization)
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), token.as_bytes()))
}

fn valid_http_session_id(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= MAX_HTTP_SESSION_ID_BYTES
        && session.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

fn session_is_live(
    sessions: &Mutex<HashMap<String, Instant>>,
    session: &str,
    clock: impl FnOnce() -> Instant,
    timeout: Duration,
) -> Result<bool> {
    let mut sessions = sessions
        .lock()
        .map_err(|_| anyhow::anyhow!("MCP session lock poisoned"))?;
    let now = clock();
    match sessions.get(session).copied() {
        Some(last_used) if now.saturating_duration_since(last_used) < timeout => {
            sessions.insert(session.to_string(), now);
            Ok(true)
        }
        Some(_) => {
            sessions.remove(session);
            Ok(false)
        }
        None => Ok(false),
    }
}

fn remove_live_session(
    sessions: &Mutex<HashMap<String, Instant>>,
    session: &str,
    clock: impl FnOnce() -> Instant,
    timeout: Duration,
) -> Result<bool> {
    let mut sessions = sessions
        .lock()
        .map_err(|_| anyhow::anyhow!("MCP session lock poisoned"))?;
    let now = clock();
    match sessions.remove(session) {
        Some(last_used) => Ok(now.saturating_duration_since(last_used) < timeout),
        None => Ok(false),
    }
}

fn insert_http_session(
    sessions: &Mutex<HashMap<String, Instant>>,
    session: &str,
    clock: impl FnOnce() -> Instant,
    timeout: Duration,
) -> Result<bool> {
    let mut sessions = sessions
        .lock()
        .map_err(|_| anyhow::anyhow!("MCP session lock poisoned"))?;
    let now = clock();
    sessions.retain(|_, last_used| now.saturating_duration_since(*last_used) < timeout);
    if sessions.len() >= MAX_HTTP_SESSIONS {
        return Ok(false);
    }
    sessions.insert(session.to_string(), now);
    Ok(true)
}

async fn write_http_response<W>(
    write: &mut W,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    write_http_response_with_session(write, status, content_type, body, None).await
}

async fn write_http_response_with_session<W>(
    write: &mut W,
    status: &str,
    content_type: &str,
    body: &[u8],
    session: Option<&str>,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    let session_header = session
        .map(|session| format!("Mcp-Session-Id: {session}\r\n"))
        .unwrap_or_default();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n{session_header}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    write.write_all(header.as_bytes()).await?;
    write.write_all(body).await?;
    write.flush().await?;
    Ok(())
}

pub fn run_stdio(server: McpServer) -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(frame) => server.handle(frame),
            Err(error) => Some(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("parse error: {error}") }
            })),
        };
        if let Some(response) = response {
            writeln!(stdout, "{}", serde_json::to_string(&response)?)?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewOrchestrationTask, NewThread, ProviderProcess};
    use crate::types::{PermissionMode, ProviderId};

    fn server() -> McpServer {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "mcp thread".into(),
                cwd: cwd.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("model-1".into()),
            })
            .unwrap();
        store
            .set_thread_permission_mode(&thread.id, PermissionMode::Plan)
            .unwrap();
        store
            .add_message(
                &thread.id,
                1,
                "user",
                Some("codex"),
                Some("model-1"),
                "hello",
            )
            .unwrap();
        store
            .add_message(
                &thread.id,
                1,
                "assistant",
                Some("codex"),
                Some("model-1"),
                "world",
            )
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("model-1"))
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, crate::types::TurnPhase::Completed, None)
            .unwrap();
        store
            .add_message(&thread.id, 1, "diff", None, None, "diff --git a/a b/a")
            .unwrap();
        store.enqueue_message(&thread.id, "follow up").unwrap();
        McpServer::new(store, dir.path().to_path_buf(), cwd)
    }

    fn request(server: &McpServer, id: u64, method: &str, params: Value) -> Value {
        server
            .handle(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .unwrap()
    }

    fn tool_json(server: &McpServer, name: &str, arguments: Value) -> Value {
        let response = request(
            server,
            3,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    fn tool_result(server: &McpServer, name: &str, arguments: Value) -> (bool, Value) {
        let response = request(
            server,
            4,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        (
            result["isError"].as_bool().unwrap_or(false),
            serde_json::from_str(text).unwrap(),
        )
    }

    fn start_server() -> (McpServer, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        (
            McpServer::new(
                BatonStore::memory().unwrap(),
                root.path().to_path_buf(),
                cwd,
            ),
            root,
        )
    }

    fn fake_report() -> orchestrate::RunReport {
        orchestrate::RunReport {
            run_id: "run-test".into(),
            goal: "goal".into(),
            coordinator_provider: ProviderId::Claude,
            coordinator_model: "claude-opus-5-5".into(),
            summary: None,
            plan: orchestrate::Plan {
                summary: None,
                reply: None,
                tasks: Vec::new(),
                role_defaults_applied: true,
            },
            repo_root: None,
            dirty_source: false,
            status: "completed".into(),
            archived_at: None,
            tasks: Vec::new(),
        }
    }

    #[test]
    fn orchestration_wait_returns_when_the_run_settles_or_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let server = McpServer::new(
            BatonStore::open(&path).unwrap(),
            dir.path().to_path_buf(),
            cwd,
        );
        seed_running_orchestration(&server);

        let timed = tool_json(
            &server,
            "baton_orchestration_wait",
            json!({ "run": "run-settle", "timeout_seconds": 0.6 }),
        );
        assert_eq!(timed["settled"], false, "{timed}");
        assert_eq!(timed["timed_out"], true, "{timed}");
        assert_eq!(timed["status"], "running", "{timed}");
        assert!(timed["waited_ms"].as_u64().unwrap() >= 500, "{timed}");
        assert!(timed["report"].is_null(), "{timed}");

        let writer = BatonStore::open(&path).unwrap();
        let finish = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            writer
                .update_orchestration_task_success("task-settle-1", Some("done"), None, true)
                .unwrap();
            writer
                .finish_orchestration_run("run-settle-1", "completed")
                .unwrap();
        });
        let settled = tool_json(
            &server,
            "baton_orchestration_wait",
            json!({ "run": "run-settle", "timeout_seconds": 5 }),
        );
        finish.join().unwrap();
        assert_eq!(settled["settled"], true, "{settled}");
        assert_eq!(settled["timed_out"], false, "{settled}");
        assert_eq!(settled["status"], "completed", "{settled}");
        assert!(settled["waited_ms"].as_u64().unwrap() >= 100, "{settled}");
        assert!(settled["waited_ms"].as_u64().unwrap() < 4_000, "{settled}");
        assert_eq!(settled["report"]["status"], "completed", "{settled}");
        assert_eq!(settled["report"]["tasks"][0]["status"], "completed");
        assert_eq!(settled["report"]["tasks"][0]["text"], "done");

        let refused = tool_json(
            &server,
            "baton_orchestration_wait",
            json!({ "run": "run-settle", "timeout_seconds": 0 }),
        );
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("positive number"),
            "{refused}"
        );
        let mistyped = tool_json(
            &server,
            "baton_orchestration_wait",
            json!({ "run": "run-settle", "timeout_seconds": "soon" }),
        );
        assert!(
            mistyped["error"]
                .as_str()
                .unwrap()
                .contains("positive number"),
            "{mistyped}"
        );
        let pending = tool_json(
            &server,
            "baton_orchestration_wait",
            json!({ "run": "not-a-run", "timeout_seconds": 0.2 }),
        );
        assert_eq!(pending["settled"], false, "{pending}");
        assert_eq!(pending["timed_out"], true, "{pending}");
        assert_eq!(pending["status"], "starting", "{pending}");
        assert_eq!(pending["run_id"], "not-a-run", "{pending}");
    }

    #[test]
    fn orchestration_start_async_returns_a_run_id_before_the_run_exists() {
        let (mut server, root) = start_server();
        let project = root.path().join("project").canonicalize().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let recorder = recorded.clone();
        server.orchestration_async_spawner = Some(Box::new(move |request, run_id| {
            recorder
                .lock()
                .unwrap()
                .push((request.goal.clone(), run_id.to_string()));
            Ok(4242)
        }));
        let response = tool_json(
            &server,
            "baton_orchestration_start",
            json!({
                "goal": "async work",
                "cwd": project,
                "confirm": true,
                "async": true,
            }),
        );
        assert_eq!(response["async"], true, "{response}");
        assert_eq!(response["status"], "starting", "{response}");
        assert_eq!(response["pid"], 4242, "{response}");
        let run_id = response["run_id"].as_str().unwrap().to_string();
        crate::orchestrate::validate_run_id(&run_id).unwrap();
        assert!(server.store.list_orchestration_runs(10).unwrap().is_empty());
        let events = server.store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "orchestration.start_request");
        assert_eq!(events[0].payload_digest.len(), 64);
        assert_eq!(
            events[0].target.as_deref(),
            response["audit_request_id"].as_str()
        );
        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "async work");
        assert_eq!(recorded[0].1, run_id);
    }

    #[test]
    fn async_child_maps_every_permission_mode() {
        use crate::types::PermissionMode;
        assert_eq!(child_permission_flag(PermissionMode::Default), None);
        assert_eq!(
            child_permission_flag(PermissionMode::AcceptEdits),
            Some("--full-auto")
        );
        assert_eq!(child_permission_flag(PermissionMode::Plan), Some("--plan"));
        assert_eq!(
            child_permission_flag(PermissionMode::BypassPermissions),
            Some("--dangerously-skip-permissions")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_async_child_records_a_failed_run() {
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("false").status().unwrap();
        assert!(!status.success());
        record_failed_async_run(
            dir.path(),
            "0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab",
            4242,
            "failed goal",
            ProviderId::Codex,
            "model-1",
            status,
        )
        .unwrap();
        let database = dir.path().join("baton.sqlite");
        let store = BatonStore::open(&database).unwrap();
        let run = store
            .find_orchestration_runs("0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab")
            .unwrap()
            .into_iter()
            .find(|run| run.id == "0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab")
            .expect("the failed run row");
        assert_eq!(run.status, "failed");
        assert!(run.summary.unwrap_or_default().contains("exit"));
        let actions = store
            .list_audit_events(10)
            .unwrap()
            .into_iter()
            .map(|event| event.action)
            .collect::<Vec<_>>();
        assert!(actions.iter().any(|action| action == "orchestration.start"));
        assert!(actions
            .iter()
            .any(|action| action == "orchestration.settle"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_async_child_does_not_settle_another_owners_run() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("baton.sqlite");
        let store = BatonStore::open(&database).unwrap();
        let id = "0f7c2f5e-1d2a-4c3b-8e9f-0123456789ab";
        let event = crate::audit::event(
            crate::audit::MCP_STDIO_ACTOR,
            "test",
            Some(id),
            None,
            crate::audit::AuditAction::OrchestrationStart,
            &json!({"run_id": id}),
        )
        .unwrap();
        store
            .create_orchestration_run_owned_with_audit(
                &NewOrchestrationRun::new(
                    id,
                    "another owner",
                    ProviderId::Codex,
                    "model-1",
                    None,
                    "{}",
                    false,
                ),
                Some(9999),
                None,
                &event,
            )
            .unwrap();
        let status = std::process::Command::new("false").status().unwrap();
        record_failed_async_run(
            dir.path(),
            id,
            4242,
            "another owner",
            ProviderId::Codex,
            "model-1",
            status,
        )
        .unwrap();
        let run = store
            .find_orchestration_runs(id)
            .unwrap()
            .into_iter()
            .find(|run| run.id == id)
            .unwrap();
        assert_eq!(run.status, "running");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_async_child_settles_its_run_and_closes_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("baton.sqlite");
        let store = BatonStore::open(&database).unwrap();
        let id = "1f7c2f5e-1d2a-4c3b-8e9f-0123456789ab";
        // A real host can own a small PID such as 4242. This value exceeds
        // every supported PID maximum, so the owner is always dead.
        const DEAD_PID: u32 = u32::MAX - 1;
        let event = crate::audit::event(
            crate::audit::MCP_STDIO_ACTOR,
            "test",
            Some(id),
            None,
            crate::audit::AuditAction::OrchestrationStart,
            &json!({"run_id": id}),
        )
        .unwrap();
        store
            .create_orchestration_run_owned_with_audit(
                &NewOrchestrationRun::new(
                    id,
                    "own run",
                    ProviderId::Codex,
                    "model-1",
                    None,
                    "{}",
                    false,
                ),
                Some(DEAD_PID),
                None,
                &event,
            )
            .unwrap();
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-own-1",
                run_id: id,
                position: 1,
                title: "worker",
                provider: &ProviderId::Codex.into(),
                model: "model-1",
                prompt: "do it",
                worktree_path: None,
                branch: None,
                commit_sha: None,
                thread_id: None,
                status: "running",
                text: None,
                error: None,
                created_at: "2026-12-02T00:00:00Z",
                finished_at: None,
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        let status = std::process::Command::new("false").status().unwrap();
        record_failed_async_run(
            dir.path(),
            id,
            DEAD_PID,
            "own run",
            ProviderId::Codex,
            "model-1",
            status,
        )
        .unwrap();
        let run = store
            .find_orchestration_runs(id)
            .unwrap()
            .into_iter()
            .find(|run| run.id == id)
            .unwrap();
        assert_eq!(run.status, "failed");
        let tasks = store.list_orchestration_tasks(id).unwrap();
        assert_eq!(tasks[0].status, "failed");
    }

    #[test]
    fn orchestration_wait_polls_until_a_pending_run_appears() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let server = McpServer::new(
            BatonStore::open(&path).unwrap(),
            dir.path().to_path_buf(),
            cwd,
        );
        let writer = BatonStore::open(&path).unwrap();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            writer
                .create_orchestration_run(&NewOrchestrationRun::new(
                    "pending-run-1",
                    "wait for me",
                    ProviderId::Codex,
                    "model-1",
                    Some("waited"),
                    r#"{"summary":"waited","reply":"done"}"#,
                    false,
                ))
                .unwrap();
            writer
                .finish_orchestration_run("pending-run-1", "completed")
                .unwrap();
        });
        let value = tool_json(
            &server,
            "baton_orchestration_wait",
            json!({ "run": "pending-run-1", "timeout_seconds": 5 }),
        );
        worker.join().unwrap();
        assert_eq!(value["settled"], true, "{value}");
        assert_eq!(value["timed_out"], false, "{value}");
        assert_eq!(value["status"], "completed", "{value}");
        assert_eq!(value["report"]["goal"], "wait for me", "{value}");
        assert!(value["waited_ms"].as_u64().unwrap() >= 100, "{value}");
        assert!(value["waited_ms"].as_u64().unwrap() < 4_000, "{value}");
    }

    #[test]
    fn orchestration_start_refuses_confirmation_and_bad_arguments_without_rows() {
        let (server, root) = start_server();
        let project = root.path().join("project").canonicalize().unwrap();
        let missing_cwd = project.join("missing-dir");
        let cases = [
            (
                json!({"goal": "do work"}),
                "confirm must be true to start orchestration".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": false}),
                "confirm must be true to start orchestration".to_string(),
            ),
            (
                json!({"goal": "   ", "confirm": true}),
                "goal is required".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "max_tasks": 0}),
                "max_tasks must be an integer between 1 and 16".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "max_tasks": 17}),
                "max_tasks must be an integer between 1 and 16".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "max_tasks": "4"}),
                "max_tasks must be an integer between 1 and 16".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "max_tasks": 4.5}),
                "max_tasks must be an integer between 1 and 16".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "timeout_seconds": 0}),
                "timeout_seconds must be an integer between 1 and 3600".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "timeout_seconds": 3601}),
                "timeout_seconds must be an integer between 1 and 3600".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "cwd": 5}),
                "cwd must be a string".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "plan_file": 5}),
                "plan_file must be a string".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "plan_file": ""}),
                "plan_file must not be empty".to_string(),
            ),
            (
                json!({"goal": "do work", "confirm": true, "cwd": "missing-dir"}),
                format!(
                    "cwd is not an existing directory: {}",
                    missing_cwd.display()
                ),
            ),
        ];
        for (arguments, expected) in cases {
            let (is_error, error) = tool_result(&server, "baton_orchestration_start", arguments);
            assert!(is_error, "{error}");
            assert_eq!(error["error"].as_str(), Some(expected.as_str()), "{error}");
        }
        assert!(server.store.list_audit_events(10).unwrap().is_empty());
        assert!(server.store.list_orchestration_runs(10).unwrap().is_empty());
    }

    #[test]
    fn orchestration_start_rejects_an_existing_cwd_outside_the_server_root() {
        let (server, root) = start_server();
        std::fs::create_dir_all(root.path().join("outside")).unwrap();
        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true, "cwd": "../outside"}),
        );
        assert!(is_error, "{error}");
        assert_eq!(
            error["error"].as_str(),
            Some("cwd must stay inside the server working directory")
        );
        assert!(server.store.list_audit_events(10).unwrap().is_empty());
        assert!(server.store.list_orchestration_runs(10).unwrap().is_empty());
    }

    #[test]
    fn orchestration_start_accepts_a_descendant_cwd() {
        let (server, root) = start_server();
        let descendant = root.path().join("project").join("nested");
        std::fs::create_dir_all(&descendant).unwrap();
        let expected = descendant.canonicalize().unwrap();
        let seen = Arc::new(Mutex::new(None));
        let seen_clone = seen.clone();
        let server = server.with_orchestration_runner(Box::new(move |request, _cancel| {
            *seen_clone.lock().unwrap() = Some(request.cwd.clone());
            Ok(fake_report())
        }));
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true, "cwd": "../project/nested"}),
        );
        assert!(!is_error, "{value}");
        assert_eq!(seen.lock().unwrap().clone(), Some(expected));
    }

    #[cfg(unix)]
    #[test]
    fn orchestration_start_resolves_a_symlinked_server_cwd() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        let link = root.path().join("link");
        symlink(&target, &link).unwrap();
        let server = McpServer::new(
            BatonStore::memory().unwrap(),
            root.path().to_path_buf(),
            link,
        );
        let seen = Arc::new(Mutex::new(None));
        let seen_clone = seen.clone();
        let server = server.with_orchestration_runner(Box::new(move |request, _cancel| {
            *seen_clone.lock().unwrap() = Some(request.cwd.clone());
            Ok(fake_report())
        }));
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true}),
        );
        assert!(!is_error, "{value}");
        assert_eq!(
            seen.lock().unwrap().clone(),
            Some(target.canonicalize().unwrap())
        );
    }

    #[test]
    fn http_lists_wait_and_keeps_only_start_stdio_only() {
        let (http_server, _root) = start_server();
        let http = http_server.with_http();
        let names = http
            .visible_tools(http.scope)
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
            .collect::<Vec<_>>();
        assert!(names.iter().any(|name| name == "baton_orchestration_wait"));
        assert!(!names.iter().any(|name| name == "baton_orchestration_start"));
        let init = request(&http, 2, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(
            instructions.contains("runs outside the HTTP server lock"),
            "{instructions}"
        );
    }

    #[test]
    fn http_scopes_limit_the_tool_list_and_refuse_by_name() {
        let (server, _root) = start_server();
        let read = server.with_http().with_scope(Some(McpScope::Read));
        let read_names = read
            .visible_tools(read.scope)
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect::<Vec<_>>();
        for hidden in ["baton_fork", "baton_send", "baton_orchestration_settle"] {
            assert!(!read_names.iter().any(|name| name == hidden), "{hidden}");
        }
        assert!(read_names.iter().any(|name| name == "baton_queue"));
        let refused = request(
            &read,
            1,
            "tools/call",
            json!({"name": "baton_send", "arguments": {"thread": "x", "text": "y"}}),
        );
        assert_eq!(refused["error"]["code"], -32003, "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("read scope refuses baton_send"),
            "{refused}"
        );
        let clear = request(
            &read,
            2,
            "tools/call",
            json!({"name": "baton_queue", "arguments": {"thread": "x", "clear": true}}),
        );
        assert_eq!(clear["error"]["code"], -32003, "{clear}");
        let status = request(
            &read,
            3,
            "tools/call",
            json!({"name": "baton_status", "arguments": {}}),
        );
        assert!(status.get("error").is_none(), "{status}");

        let (server, _root) = start_server();
        let operate = server.with_http().with_scope(Some(McpScope::Operate));
        let operate_names = operate
            .visible_tools(operate.scope)
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect::<Vec<_>>();
        assert!(operate_names.iter().any(|name| name == "baton_send"));
        assert!(operate_names.iter().any(|name| name == "baton_fork"));
        assert!(!operate_names
            .iter()
            .any(|name| name == "baton_orchestration_settle"));
        let settle = request(
            &operate,
            4,
            "tools/call",
            json!({"name": "baton_orchestration_settle", "arguments": {"run": "x", "status": "cancelled"}}),
        );
        assert_eq!(settle["error"]["code"], -32003, "{settle}");
        assert!(
            settle["error"]["message"]
                .as_str()
                .unwrap()
                .contains("operate scope refuses"),
            "{settle}"
        );
        let clear = request(
            &operate,
            5,
            "tools/call",
            json!({"name": "baton_queue", "arguments": {"thread": "x", "clear": true}}),
        );
        assert_eq!(clear["error"]["code"], -32003, "{clear}");
        assert!(
            clear["error"]["message"]
                .as_str()
                .unwrap()
                .contains("admin scope"),
            "{clear}"
        );

        let (server, _root) = start_server();
        let admin = server.with_http().with_scope(Some(McpScope::Admin));
        let admin_names = admin
            .visible_tools(admin.scope)
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect::<Vec<_>>();
        for name in ["baton_fork", "baton_send", "baton_orchestration_settle"] {
            assert!(admin_names.iter().any(|visible| visible == name), "{name}");
        }
    }

    #[test]
    fn a_project_allowlist_refuses_send_fork_and_clear_outside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("inside");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let store = BatonStore::memory().unwrap();
        let make = |cwd: &std::path::Path| {
            store
                .create_thread(NewThread {
                    title: cwd.display().to_string(),
                    cwd: cwd.to_string_lossy().to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: Some("model-1".into()),
                })
                .unwrap()
        };
        let inside_thread = make(&inside);
        let outside_thread = make(&outside);
        let server = McpServer::new(store, dir.path().to_path_buf(), dir.path().to_path_buf())
            .with_http()
            .with_allowed_projects(crate::mcp::canonical_projects([inside.clone()]).unwrap());
        let sent = tool_json(
            &server,
            "baton_send",
            json!({ "thread": inside_thread.id, "text": "inside" }),
        );
        assert_eq!(sent["queued"], true, "{sent}");
        for (tool, arguments) in [
            (
                "baton_send",
                json!({ "thread": outside_thread.id, "text": "outside" }),
            ),
            ("baton_fork", json!({ "thread": outside_thread.id })),
            (
                "baton_queue",
                json!({ "thread": outside_thread.id, "clear": true }),
            ),
        ] {
            let (is_error, value) = tool_result(&server, tool, arguments);
            assert!(is_error, "{tool}: {value}");
            assert!(
                value["error"].as_str().unwrap().contains("not_permitted"),
                "{tool}: {value}"
            );
        }
        let init = request(&server, 1, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("1 project root(s)"), "{instructions}");
    }

    #[test]
    fn a_project_allowlist_resolves_a_relative_thread_cwd_against_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(dir.path().join("outside")).unwrap();
        let store = BatonStore::memory().unwrap();
        let make = |cwd: &str| {
            store
                .create_thread(NewThread {
                    title: cwd.to_string(),
                    cwd: cwd.to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: Some("model-1".into()),
                })
                .unwrap()
        };
        let inside_thread = make("inside");
        let outside_thread = make("outside");
        let server = McpServer::new(store, dir.path().to_path_buf(), dir.path().to_path_buf())
            .with_http()
            .with_allowed_projects(crate::mcp::canonical_projects([inside.clone()]).unwrap());
        let sent = tool_json(
            &server,
            "baton_send",
            json!({ "thread": inside_thread.id, "text": "inside" }),
        );
        assert_eq!(sent["queued"], true, "{sent}");
        let (is_error, value) = tool_result(
            &server,
            "baton_send",
            json!({ "thread": outside_thread.id, "text": "outside" }),
        );
        assert!(is_error, "{value}");
        assert!(
            value["error"].as_str().unwrap().contains("not_permitted"),
            "{value}"
        );
    }

    #[test]
    fn canonical_projects_require_existing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let roots = crate::mcp::canonical_projects([dir.path().to_path_buf()]).unwrap();
        assert_eq!(
            roots,
            vec![dir
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .to_string()]
        );
        assert!(crate::mcp::canonical_projects([file]).is_err());
        assert!(crate::mcp::canonical_projects([dir.path().join("missing")]).is_err());
    }

    #[test]
    fn http_initialize_names_the_scope() {
        let (server, _root) = start_server();
        let read = server.with_http().with_scope(Some(McpScope::Read));
        let init = request(&read, 1, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("read scope"), "{instructions}");
        assert!(instructions.contains("baton_send"), "{instructions}");
        assert!(instructions.contains("blocked"), "{instructions}");
        let (server, _root) = start_server();
        let all = server.with_http();
        let init = request(&all, 2, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("all scopes"), "{instructions}");
    }

    #[test]
    fn orchestration_start_refuses_http_and_read_only_before_writing() {
        let (http_server, _http_root) = start_server();
        let http = http_server.with_http();
        let response = request(
            &http,
            7,
            "tools/call",
            json!({"name": "baton_orchestration_start", "arguments": {"goal": "x", "confirm": true}}),
        );
        assert_eq!(response["error"]["code"], -32003);
        assert!(http
            .visible_tools(http.scope)
            .iter()
            .all(|tool| tool["name"] != "baton_orchestration_start"));

        let (read_only_server, _read_only_root) = start_server();
        let read_only = read_only_server.read_only();
        let response = request(
            &read_only,
            8,
            "tools/call",
            json!({"name": "baton_orchestration_start", "arguments": {"goal": "x", "confirm": true}}),
        );
        assert_eq!(response["error"]["code"], -32003);
        assert!(read_only
            .visible_tools(read_only.scope)
            .iter()
            .all(|tool| tool["name"] != "baton_orchestration_start"));
        assert!(read_only.store.list_audit_events(10).unwrap().is_empty());
    }

    fn seed_start_request(server: &McpServer, target: &str, result: &str) {
        let event = crate::audit::event_with_result(
            crate::audit::MCP_STDIO_ACTOR,
            "test",
            Some(target),
            None,
            crate::audit::AuditAction::OrchestrationStartRequest,
            &json!({ "goal": "seeded" }),
            result,
        )
        .unwrap();
        server.store.append_audit_event(&event).unwrap();
    }

    fn start_budget_server(cap: Option<u32>) -> (McpServer, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baton.sqlite");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let server = McpServer::new(
            BatonStore::open(&path).unwrap(),
            dir.path().to_path_buf(),
            cwd.clone(),
        )
        .with_max_starts_per_day(cap);
        (server, dir, path)
    }

    #[test]
    fn a_start_budget_refuses_after_the_daily_cap() {
        let (server, _dir, _path) = start_budget_server(Some(2));
        seed_start_request(&server, "request-1", "accepted");
        seed_start_request(&server, "request-2", "accepted");
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({ "goal": "over budget", "confirm": true }),
        );
        assert!(is_error, "{value}");
        let error = value["error"].as_str().unwrap();
        assert!(error.contains("budget exhausted"), "{error}");
        assert!(error.contains("--max-starts-per-day"), "{error}");
        assert_eq!(server.store.list_audit_events(10).unwrap().len(), 2);
    }

    #[test]
    fn a_start_budget_comes_from_the_config() {
        let (server, dir, _path) = start_budget_server(None);
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"mcp":{"maxStartsPerDay":1}}"#,
        )
        .unwrap();
        seed_start_request(&server, "request-1", "accepted");
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({ "goal": "over budget", "confirm": true }),
        );
        assert!(is_error, "{value}");
        let error = value["error"].as_str().unwrap();
        assert!(error.contains("budget exhausted"), "{error}");
        assert!(error.contains("mcp.maxStartsPerDay"), "{error}");
    }

    #[test]
    fn a_malformed_config_refuses_even_with_a_flag() {
        let (server, dir, _path) = start_budget_server(Some(1));
        std::fs::write(dir.path().join("config.json"), "{broken").unwrap();
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({ "goal": "must fail", "confirm": true }),
        );
        assert!(is_error, "{value}");
        assert!(
            value["error"].as_str().unwrap().contains("cannot parse"),
            "{value}"
        );
    }

    #[test]
    fn a_refused_start_does_not_consume_the_budget() {
        let (server, _dir, _path) = start_budget_server(Some(1));
        seed_start_request(&server, "request-1", "refused");
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({ "goal": "still allowed", "confirm": false }),
        );
        assert!(is_error, "{value}");
        assert!(
            value["error"]
                .as_str()
                .unwrap()
                .contains("confirm must be true"),
            "{value}"
        );
        let count = server
            .store
            .count_accepted_audit_events_since(
                "orchestration.start_request",
                "1970-01-01T00:00:00.000Z",
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn initialize_reports_the_start_budget() {
        let (server, _root) = start_server();
        let server = server.with_max_starts_per_day(Some(3));
        let init = request(&server, 1, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(
            instructions.contains("3 accepted runs per UTC day"),
            "{instructions}"
        );
    }

    #[test]
    fn orchestration_start_writes_a_request_audit_row_and_fails_before_a_run() {
        let (server, _root) = start_server();
        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true}),
        );
        assert!(is_error, "{error}");
        let events = server.store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "orchestration.start_request");
        assert_eq!(events[0].actor, crate::audit::MCP_STDIO_ACTOR);
        assert_eq!(events[0].result, "accepted");
        assert!(events[0].target.is_some());
        assert!(server.store.list_orchestration_runs(10).unwrap().is_empty());
    }

    #[test]
    fn orchestration_start_rejects_an_oversized_plan_before_audit() {
        let (server, root) = start_server();
        let plan = root.path().join("project").join("plan.json");
        std::fs::write(&plan, vec![b'{'; orchestrate::MAX_PLAN_BYTES + 1]).unwrap();
        assert_eq!(std::fs::metadata(&plan).unwrap().len(), 65_537);

        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true, "plan_file": "plan.json"}),
        );
        assert!(is_error, "{error}");
        assert_eq!(
            error["error"].as_str(),
            Some("orchestration plan exceeds 65536 bytes")
        );
        assert!(server.store.list_audit_events(10).unwrap().is_empty());
        assert!(server.store.list_orchestration_runs(10).unwrap().is_empty());
    }

    #[test]
    fn orchestration_start_returns_a_report_and_passes_the_server_mode() {
        let (server, root) = start_server();
        let project = root.path().join("project");
        std::fs::write(project.join("plan.json"), "{}").unwrap();
        let expected_cwd = project.canonicalize().unwrap();
        let expected_plan = expected_cwd.join("plan.json").canonicalize().unwrap();
        let expected_payload = json!({
            "goal": "do work",
            "cwd": expected_cwd.display().to_string(),
            "max_tasks": 2,
            "plan_file": expected_plan.display().to_string(),
            "timeout_seconds": 30,
            "permission_mode": "acceptEdits",
            "async": false,
            "run_id": null,
        });
        let expected_digest = crate::audit::payload_digest(&expected_payload).unwrap();
        let seen = Arc::new(Mutex::new(None));
        let seen_clone = seen.clone();
        let server = server
            .with_permission_mode(PermissionMode::AcceptEdits)
            .with_orchestration_runner(Box::new(move |request, _cancel| {
                *seen_clone.lock().unwrap() = Some((
                    request.permission_mode,
                    request.provider,
                    request.model.clone(),
                    request.cwd.clone(),
                    request.max_tasks,
                    request.plan_file.clone(),
                    request.timeout,
                ));
                Ok(fake_report())
            }));
        let started = Instant::now();
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({
                "goal": "do work",
                "confirm": true,
                "max_tasks": 2,
                "timeout_seconds": 30,
                "plan_file": "plan.json",
                "effort": "max",
                "provider": "codex",
                "model": "ignored"
            }),
        );
        let elapsed = started.elapsed();
        assert!(!is_error, "{value}");
        assert!(
            elapsed < Duration::from_secs(5),
            "immediate success waited {elapsed:?} against a 30 second timeout"
        );
        assert_eq!(value["started_by"], "mcp");
        let audit_request_id = value["audit_request_id"]
            .as_str()
            .expect("audit_request_id must be a string");
        assert_eq!(value["report"]["run_id"], "run-test");
        let seen = seen.lock().unwrap().clone().expect("runner was not called");
        assert_eq!(seen.0, PermissionMode::AcceptEdits);
        assert_eq!(seen.1, ProviderId::Claude);
        assert_eq!(seen.2, "claude-opus-5-5");
        assert_eq!(seen.3, expected_cwd);
        assert_eq!(seen.4, 2);
        assert_eq!(seen.5.as_deref(), Some(expected_plan.as_path()));
        assert_eq!(seen.6, Duration::from_secs(30));
        let events = server.store.list_audit_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "orchestration.start_request");
        assert_eq!(events[0].target.as_deref(), Some(audit_request_id));
        assert_eq!(events[0].payload_digest, expected_digest);
    }

    #[test]
    fn orchestration_start_uses_a_configured_provider_default_model() {
        let (server, root) = start_server();
        std::fs::write(
            root.path().join("config.json"),
            r#"{"defaultModels":{"claude":"gateway/claude"}}"#,
        )
        .unwrap();
        let seen = Arc::new(Mutex::new(None));
        let seen_clone = seen.clone();
        let server = server.with_orchestration_runner(Box::new(move |request, _cancel| {
            *seen_clone.lock().unwrap() = Some(request.model.clone());
            Ok(fake_report())
        }));

        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true}),
        );
        assert!(!is_error, "{value}");
        assert_eq!(seen.lock().unwrap().as_deref(), Some("gateway/claude"));
    }

    #[test]
    fn orchestration_start_timeout_sets_cancel_and_returns_cancelled() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let (server, _root) = start_server();
        let observed = Arc::new(AtomicBool::new(false));
        let observed_clone = observed.clone();
        let server = server.with_orchestration_runner(Box::new(move |_request, cancel| {
            for _ in 0..500 {
                if cancel.is_cancelled() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            observed_clone.store(cancel.is_cancelled(), Ordering::Relaxed);
            Err(anyhow::anyhow!(orchestrate::CANCELLED_ERROR))
        }));
        let (is_error, value) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true, "timeout_seconds": 1}),
        );
        assert!(is_error, "{value}");
        assert_eq!(value["error"].as_str(), Some("orchestration cancelled"));
        assert!(
            observed.load(Ordering::Relaxed),
            "runner did not observe cancellation"
        );
    }

    #[test]
    fn orchestration_start_refuses_a_missing_server_cwd() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        let server = McpServer::new(
            BatonStore::memory().unwrap(),
            root.path().to_path_buf(),
            missing.clone(),
        );
        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true}),
        );
        assert!(is_error, "{error}");
        let expected = format!("cwd is not an existing directory: {}", missing.display());
        assert_eq!(error["error"].as_str(), Some(expected.as_str()), "{error}");
        assert!(server.store.list_audit_events(10).unwrap().is_empty());
    }

    #[test]
    fn orchestration_start_rejects_an_outside_plan_goal_cap_and_directory() {
        let (server, root) = start_server();
        let cwd = root.path().join("project");
        let outside = root.path().join("outside.json");
        std::fs::write(&outside, "{}").unwrap();
        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({
                "goal": "do work",
                "confirm": true,
                "plan_file": outside.display().to_string()
            }),
        );
        assert!(is_error);
        assert!(
            error
                .to_string()
                .contains("plan_file must stay inside the working directory"),
            "{error}"
        );
        let directory = cwd.join("plan-dir");
        std::fs::create_dir_all(&directory).unwrap();
        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true, "plan_file": "plan-dir"}),
        );
        assert!(is_error);
        assert!(
            error
                .to_string()
                .contains("plan_file is not an existing regular file"),
            "{error}"
        );
        let (is_error, error) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "x".repeat(orchestrate::MAX_ORCHESTRATION_GOAL_BYTES + 1), "confirm": true}),
        );
        assert!(is_error);
        assert!(
            error
                .to_string()
                .contains("orchestration goal exceeds 6144 bytes"),
            "{error}"
        );
        assert!(server.store.list_audit_events(10).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn orchestration_start_rejects_a_symlinked_plan_file() {
        use std::os::unix::fs::symlink;

        let (server, root) = start_server();
        let cwd = root.path().join("project");
        let outside = root.path().join("outside.json");
        std::fs::write(&outside, "{}").unwrap();
        let link = cwd.join("plan.json");
        symlink(&outside, &link).unwrap();
        let (is_error, _) = tool_result(
            &server,
            "baton_orchestration_start",
            json!({"goal": "do work", "confirm": true, "plan_file": "plan.json"}),
        );
        assert!(is_error);
        assert!(server.store.list_audit_events(10).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn token_file_requires_a_private_regular_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        let token = "a".repeat(64);
        std::fs::write(&path, format!("{token}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token_file(&path).unwrap(), token);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = read_token_file(&path).unwrap_err();
        assert!(error.to_string().contains("0600"), "{error}");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("token-link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let error = read_token_file(&link).unwrap_err();
        assert!(error.to_string().contains("symlink"), "{error}");
    }

    #[cfg(unix)]
    fn tls_fixture(dir: &tempfile::TempDir) -> (PathBuf, PathBuf, String) {
        use std::os::unix::fs::PermissionsExt;

        let cert_path = dir.path().join("cert.pem");
        let key_path = dir.path().join("key.pem");
        let status = std::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout"])
            .arg(&key_path)
            .arg("-out")
            .arg(&cert_path)
            .args([
                "-days",
                "1",
                "-subj",
                "/CN=localhost",
                "-addext",
                "subjectAltName=DNS:localhost,IP:127.0.0.1",
                "-addext",
                "extendedKeyUsage=serverAuth",
                "-addext",
                "keyUsage=digitalSignature,keyEncipherment",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("openssl is required for the TLS tests");
        assert!(status.success(), "openssl could not create the TLS fixture");
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cert_pem = std::fs::read_to_string(&cert_path).unwrap();
        (cert_path, key_path, cert_pem)
    }

    #[cfg(unix)]
    #[test]
    fn tls_identity_requires_a_private_key() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let (cert_path, key_path, _) = tls_fixture(&dir);
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = match read_tls_identity(&cert_path, &key_path) {
            Ok(_) => panic!("a public TLS key must be refused"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("TLS key"), "{error}");
        assert!(error.to_string().contains("0600"), "{error}");

        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        if let Err(error) = read_tls_identity(&cert_path, &key_path) {
            panic!("valid TLS identity was refused: {error:#}");
        }

        let link = dir.path().join("key-link");
        std::os::unix::fs::symlink(&key_path, &link).unwrap();
        let error = match read_tls_identity(&cert_path, &link) {
            Ok(_) => panic!("a symlinked TLS key must be refused"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("symlink"), "{error}");
    }

    #[test]
    fn tls_identity_rejects_invalid_pem() {
        let dir = tempfile::tempdir().unwrap();
        let cert_path = dir.path().join("cert.pem");
        let key_path = dir.path().join("key.pem");
        std::fs::write(&cert_path, "not a certificate").unwrap();
        std::fs::write(&key_path, "not a key").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let error = match read_tls_identity(&cert_path, &key_path) {
            Ok(_) => panic!("invalid PEM must be refused"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("TLS"), "{error}");
    }

    #[test]
    fn tls_bind_policy_requires_encryption_or_an_overlay() {
        use std::net::{IpAddr, Ipv4Addr};

        assert!(check_http_bind(IpAddr::V4(Ipv4Addr::LOCALHOST), false, false).is_ok());
        assert!(
            check_http_bind(IpAddr::V4(Ipv4Addr::UNSPECIFIED), false, false).is_err(),
            "a plain non-loopback bind needs an overlay"
        );
        assert!(check_http_bind(IpAddr::V4(Ipv4Addr::UNSPECIFIED), true, false).is_ok());
        assert!(check_http_bind(IpAddr::V4(Ipv4Addr::UNSPECIFIED), false, true).is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tls_serves_initialize_after_a_handshake() {
        let dir = tempfile::tempdir().unwrap();
        let (cert_path, key_path, cert_pem) = tls_fixture(&dir);
        let identity = read_tls_identity(&cert_path, &key_path).unwrap();
        let acceptor =
            tokio_native_tls::TlsAcceptor::from(native_tls::TlsAcceptor::new(identity).unwrap());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let server = Arc::new(Mutex::new(server()));
        let token = "a".repeat(64);
        let auth = format!("Bearer {token}");
        let expected_token = token.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(stream).await.unwrap();
            serve_http_connection(
                stream,
                server,
                AuthSnapshot::Single(expected_token),
                Arc::new(Mutex::new(HashMap::new())),
            )
            .await
            .unwrap();
        });

        let root = native_tls::Certificate::from_pem(cert_pem.as_bytes()).unwrap();
        let connector = native_tls::TlsConnector::builder()
            .add_root_certificate(root)
            .build()
            .unwrap();
        let connector = tokio_native_tls::TlsConnector::from(connector);
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut stream = connector.connect("localhost", stream).await.unwrap();
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })
        .to_string();
        stream
            .write_all(http_post(Some(&auth), &initialize, None).as_bytes())
            .await
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8_lossy(&response);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("\"serverInfo\""), "{response}");
        server_task.await.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keychain_token_source_reads_a_stored_token() {
        let root = tempfile::tempdir().unwrap();
        let keychain = crate::keychain::Keychain::with_command(
            crate::keychain::Kind::Security,
            crate::keychain::fake_security(root.path()),
        );
        let token = "k".repeat(64);
        keychain.store("mcp-token", &token).unwrap();
        let source = TokenSource::Keychain {
            keychain,
            account: "mcp-token".into(),
        };
        assert_eq!(source.read().unwrap(), token);
    }

    #[cfg(unix)]
    #[test]
    fn keychain_token_source_names_a_missing_account() {
        let root = tempfile::tempdir().unwrap();
        let keychain = crate::keychain::Keychain::with_command(
            crate::keychain::Kind::Security,
            crate::keychain::fake_security(root.path()),
        );
        let error = TokenSource::Keychain {
            keychain,
            account: "missing".into(),
        }
        .read()
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("no MCP token in keychain account"),
            "{error}"
        );
    }

    #[test]
    fn token_reload_keeps_the_old_value_when_the_file_is_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        let token = "a".repeat(64);
        std::fs::write(&path, &token).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let auth = HttpAuth::Single(TokenSource::File(path.clone()));
        let loaded = auth.load().unwrap();
        let AuthSnapshot::Single(current) = &loaded else {
            panic!("expected a single-token snapshot");
        };
        assert_eq!(current, &token);

        std::fs::write(&path, "short").unwrap();
        let error = auth.load().unwrap_err();
        assert!(error.to_string().contains("32 to 512"), "{error}");
        let AuthSnapshot::Single(current) = &loaded else {
            panic!("expected a single-token snapshot");
        };
        assert_eq!(current, &token);
    }

    async fn http_request(
        server: Arc<Mutex<McpServer>>,
        token: &str,
        sessions: HttpSessions,
        request: &str,
    ) -> String {
        let (mut client, server_side) = tokio::io::duplex(16 * 1024);
        let auth = AuthSnapshot::Single(token.to_string());
        let handle = tokio::spawn(serve_http_connection(server_side, server, auth, sessions));
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        handle.await.unwrap().unwrap();
        String::from_utf8_lossy(&response).to_string()
    }

    fn http_post(auth: Option<&str>, body: &str, session: Option<&str>) -> String {
        http_post_accept(auth, body, session, None)
    }

    fn http_post_accept(
        auth: Option<&str>,
        body: &str,
        session: Option<&str>,
        accept: Option<&str>,
    ) -> String {
        let accept = accept
            .map(|value| format!("Accept: {value}\r\n"))
            .unwrap_or_default();
        let auth = auth
            .map(|value| format!("Authorization: {value}\r\n"))
            .unwrap_or_default();
        let session = session
            .map(|value| format!("Mcp-Session-Id: {value}\r\n"))
            .unwrap_or_default();
        format!(
            "POST /mcp HTTP/1.1\r\nHost: localhost\r\n{auth}{session}{accept}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn http_session(response: &str) -> Option<String> {
        response.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("mcp-session-id")
                .then(|| value.trim().to_string())
        })
    }

    #[tokio::test]
    async fn http_requires_a_bearer_and_answers_initialize() {
        let server = Arc::new(Mutex::new(server()));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        })
        .to_string();

        let unauthorized = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some("Bearer wrong"), &initialize, None),
        )
        .await;
        assert!(unauthorized.starts_with("HTTP/1.1 401"), "{unauthorized}");

        let unauthorized_get = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            "GET /mcp HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(
            unauthorized_get.starts_with("HTTP/1.1 401"),
            "{unauthorized_get}"
        );

        let accepted = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&format!("Bearer {token}")), &initialize, None),
        )
        .await;
        assert!(accepted.starts_with("HTTP/1.1 200"), "{accepted}");
        assert!(accepted.contains("\"serverInfo\""), "{accepted}");
        assert!(accepted.contains("2025-06-18"), "{accepted}");
        let session = http_session(&accepted).expect("initialize returns a session id");

        let notification = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        })
        .to_string();
        let accepted = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(
                Some(&format!("Bearer {token}")),
                &notification,
                Some(&session),
            ),
        )
        .await;
        assert!(accepted.starts_with("HTTP/1.1 202"), "{accepted}");

        let health = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(health.starts_with("HTTP/1.1 200"), "{health}");
        assert!(health.contains("\"ok\":true"), "{health}");

        let malformed = http_request(
            server,
            &token,
            sessions,
            &http_post(Some(&format!("Bearer {token}")), "{", None),
        )
        .await;
        assert!(malformed.starts_with("HTTP/1.1 400"), "{malformed}");
        assert!(malformed.contains("-32700"), "{malformed}");
    }

    #[tokio::test]
    async fn http_get_mcp_opens_a_server_event_stream() {
        let server = Arc::new(Mutex::new(server()));
        let token = "a".repeat(64);
        let (mut client, server_side) = tokio::io::duplex(16 * 1024);
        let handle = tokio::spawn(serve_http_connection(
            server_side,
            server.clone(),
            AuthSnapshot::Single(token.clone()),
            Arc::new(Mutex::new(HashMap::new())),
        ));
        client
            .write_all(
                format!(
                    "GET /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nAccept: text/event-stream\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let mut buffer = [0u8; 1024];
            let read = tokio::time::timeout_at(deadline, client.read(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            response.extend_from_slice(&buffer[..read]);
            if String::from_utf8_lossy(&response).contains(": connected") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        assert!(text.contains("Content-Type: text/event-stream"), "{text}");
        assert!(text.contains(": connected"), "{text}");
        server
            .lock()
            .unwrap()
            .shutdown
            .store(true, Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn http_wait_does_not_block_another_tool() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baton.sqlite");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let store = BatonStore::open(&path).unwrap();
        store
            .create_thread(NewThread {
                title: "wait thread".into(),
                cwd: cwd.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("model-1".into()),
            })
            .unwrap();
        let server = McpServer::new(store, dir.path().to_path_buf(), cwd)
            .with_http()
            .with_store_path(path.clone());
        seed_running_orchestration(&server);
        let server = Arc::new(Mutex::new(server));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let auth = format!("Bearer {token}");
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })
        .to_string();
        let init = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &initialize, None),
        )
        .await;
        let session = http_session(&init).expect("an initialize session");
        let wait = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "baton_orchestration_wait",
                "arguments": { "run": "run-settle", "timeout_seconds": 5 }
            }
        })
        .to_string();
        let status = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "baton_status", "arguments": {} }
        })
        .to_string();
        let wait_request = http_post(Some(&auth), &wait, Some(&session));
        let wait_server = server.clone();
        let wait_token = token.clone();
        let wait_sessions = sessions.clone();
        let wait_task = tokio::spawn(async move {
            http_request(wait_server, &wait_token, wait_sessions, &wait_request).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let started = std::time::Instant::now();
        let status_response = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &status, Some(&session)),
        )
        .await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "status waited {:?} behind the wait",
            started.elapsed()
        );
        let status_body = status_response
            .split("\r\n\r\n")
            .nth(1)
            .expect("a status body");
        let status_envelope: Value = serde_json::from_str(status_body).unwrap();
        assert_eq!(
            status_envelope["result"]["isError"], false,
            "{status_envelope}"
        );
        assert!(
            status_envelope["result"]["content"][0]["text"].is_string(),
            "{status_envelope}"
        );
        let writer = BatonStore::open(&path).unwrap();
        writer
            .update_orchestration_task_success("task-settle-1", Some("done"), None, true)
            .unwrap();
        writer
            .finish_orchestration_run("run-settle-1", "completed")
            .unwrap();
        let waited = wait_task.await.unwrap();
        let wait_body = waited.split("\r\n\r\n").nth(1).expect("a wait body");
        let await_envelope: Value = serde_json::from_str(wait_body).unwrap();
        let text = await_envelope["result"]["content"][0]["text"]
            .as_str()
            .expect("wait text");
        let value: Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["timed_out"], false, "{value}");
        assert_eq!(value["status"], "completed", "{value}");
    }

    #[tokio::test]
    async fn http_wait_cancels_when_the_server_stops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baton.sqlite");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = McpServer::new(
            BatonStore::open(&path).unwrap(),
            dir.path().to_path_buf(),
            cwd,
        )
        .with_http()
        .with_store_path(path)
        .with_shutdown(shutdown.clone());
        let server = Arc::new(Mutex::new(server));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let auth = format!("Bearer {token}");
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })
        .to_string();
        let init = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &initialize, None),
        )
        .await;
        let session = http_session(&init).expect("an initialize session");
        let wait = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "baton_orchestration_wait",
                "arguments": { "run": "missing-run", "timeout_seconds": 30 }
            }
        })
        .to_string();
        let wait_request = http_post(Some(&auth), &wait, Some(&session));
        let wait_server = server.clone();
        let wait_token = token.clone();
        let wait_sessions = sessions.clone();
        let wait_task = tokio::spawn(async move {
            http_request(wait_server, &wait_token, wait_sessions, &wait_request).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        shutdown.store(true, Ordering::Relaxed);
        let waited = tokio::time::timeout(std::time::Duration::from_secs(2), wait_task)
            .await
            .expect("the wait must exit after shutdown")
            .unwrap();
        let body = waited.split("\r\n\r\n").nth(1).expect("a wait body");
        let envelope: Value = serde_json::from_str(body).unwrap();
        assert_eq!(envelope["result"]["isError"], true, "{envelope}");
        assert!(
            envelope["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("wait cancelled"),
            "{envelope}"
        );
    }

    #[tokio::test]
    async fn http_wait_refuses_above_the_concurrency_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baton.sqlite");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let server = McpServer::new(
            BatonStore::open(&path).unwrap(),
            dir.path().to_path_buf(),
            cwd,
        )
        .with_http()
        .with_store_path(path);
        server.http_waits.store(16, Ordering::Relaxed);
        let server = Arc::new(Mutex::new(server));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let auth = format!("Bearer {token}");
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })
        .to_string();
        let init = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &initialize, None),
        )
        .await;
        let session = http_session(&init).expect("an initialize session");
        let wait = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "baton_orchestration_wait",
                "arguments": { "run": "missing-run", "timeout_seconds": 0.2 }
            }
        })
        .to_string();
        let response = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &wait, Some(&session)),
        )
        .await;
        let body = response.split("\r\n\r\n").nth(1).expect("a wait body");
        let envelope: Value = serde_json::from_str(body).unwrap();
        assert_eq!(envelope["result"]["isError"], true, "{envelope}");
        assert!(
            envelope["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("too many concurrent orchestration waits"),
            "{envelope}"
        );
    }

    #[tokio::test]
    async fn http_frames_the_response_as_an_event_stream_when_accepted() {
        let server = Arc::new(Mutex::new(server()));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        })
        .to_string();

        let streamed = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post_accept(
                Some(&format!("Bearer {token}")),
                &initialize,
                None,
                Some("application/json, text/event-stream"),
            ),
        )
        .await;
        assert!(streamed.starts_with("HTTP/1.1 200"), "{streamed}");
        assert!(
            streamed
                .to_ascii_lowercase()
                .contains("content-type: text/event-stream"),
            "{streamed}"
        );
        let body = streamed.split("\r\n\r\n").nth(1).expect("a body");
        assert!(body.starts_with("event: message\n"), "{body}");
        let data = body
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .expect("a data line");
        let value: Value = serde_json::from_str(data).expect("the data line is JSON");
        assert!(value.get("result").is_some(), "{value}");
        assert!(
            http_session(&streamed).is_some(),
            "the session header survives SSE framing"
        );

        let plain = http_request(
            server.clone(),
            &token,
            sessions,
            &http_post_accept(
                Some(&format!("Bearer {token}")),
                &initialize,
                None,
                Some("application/json"),
            ),
        )
        .await;
        assert!(
            plain
                .to_ascii_lowercase()
                .contains("content-type: application/json"),
            "{plain}"
        );
        let body = plain.split("\r\n\r\n").nth(1).expect("a body");
        assert!(!body.starts_with("event:"), "{body}");
        serde_json::from_str::<Value>(body).expect("the JSON body parses directly");
    }

    #[tokio::test]
    async fn http_session_ids_guard_requests_and_can_be_deleted() {
        let server = Arc::new(Mutex::new(server()));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let auth = format!("Bearer {token}");
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        })
        .to_string();
        let accepted = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &initialize, None),
        )
        .await;
        assert!(accepted.starts_with("HTTP/1.1 200"), "{accepted}");
        let session = http_session(&accepted).expect("initialize returns a session id");

        let list =
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}).to_string();
        let missing = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &list, None),
        )
        .await;
        assert!(missing.starts_with("HTTP/1.1 400"), "{missing}");
        assert!(missing.contains("Mcp-Session-Id"), "{missing}");

        let listed = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &list, Some(&session)),
        )
        .await;
        assert!(listed.starts_with("HTTP/1.1 200"), "{listed}");
        assert!(listed.contains("\"tools\""), "{listed}");

        let unknown = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(
                Some(&auth),
                &list,
                Some("00000000-0000-4000-8000-000000000000"),
            ),
        )
        .await;
        assert!(unknown.starts_with("HTTP/1.1 404"), "{unknown}");

        let invalid = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &list, Some("contains a space")),
        )
        .await;
        assert!(invalid.starts_with("HTTP/1.1 400"), "{invalid}");
        assert!(invalid.contains("invalid Mcp-Session-Id"), "{invalid}");

        let too_long = "x".repeat(MAX_HTTP_SESSION_ID_BYTES + 1);
        let oversized = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &list, Some(&too_long)),
        )
        .await;
        assert!(oversized.starts_with("HTTP/1.1 400"), "{oversized}");

        let delete = format!(
            "DELETE /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: {auth}\r\nMcp-Session-Id: {session}\r\n\r\n"
        );
        let deleted = http_request(server.clone(), &token, sessions.clone(), &delete).await;
        assert!(deleted.starts_with("HTTP/1.1 204"), "{deleted}");

        let expired = http_request(
            server,
            &token,
            sessions,
            &http_post(Some(&auth), &list, Some(&session)),
        )
        .await;
        assert!(expired.starts_with("HTTP/1.1 404"), "{expired}");
    }

    #[test]
    fn http_sessions_expire_after_idle_and_activity_refreshes_them() {
        let timeout = Duration::from_secs(60);
        let sessions = Mutex::new(HashMap::new());
        let now = Instant::now();
        assert!(insert_http_session(&sessions, "session", || now, timeout).unwrap());
        assert!(session_is_live(
            &sessions,
            "session",
            || now + Duration::from_secs(30),
            timeout
        )
        .unwrap());
        assert!(session_is_live(
            &sessions,
            "session",
            || now + Duration::from_secs(89),
            timeout
        )
        .unwrap());
        assert!(!session_is_live(
            &sessions,
            "session",
            || now + Duration::from_secs(149),
            timeout
        )
        .unwrap());
        assert!(!sessions.lock().unwrap().contains_key("session"));
    }

    #[test]
    fn session_clock_is_sampled_after_the_lock() {
        let timeout = Duration::from_secs(60);
        let sessions = Mutex::new(HashMap::new());
        let now = Instant::now();
        assert!(insert_http_session(&sessions, "session", || now, timeout).unwrap());
        let live = session_is_live(
            &sessions,
            "session",
            || {
                assert!(
                    sessions.try_lock().is_err(),
                    "the clock must sample after the session lock"
                );
                now + Duration::from_secs(1)
            },
            timeout,
        )
        .unwrap();
        assert!(live);
    }

    #[test]
    fn an_expired_session_reclaims_capacity() {
        let timeout = Duration::from_secs(60);
        let sessions = Mutex::new(HashMap::new());
        let now = Instant::now();
        let expired = now.checked_sub(timeout + Duration::from_secs(1)).unwrap();
        for index in 0..MAX_HTTP_SESSIONS {
            sessions
                .lock()
                .unwrap()
                .insert(format!("expired-{index}"), expired);
        }
        assert!(insert_http_session(&sessions, "fresh", || now, timeout).unwrap());
        let sessions = sessions.lock().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions.contains_key("fresh"));
    }

    #[tokio::test]
    async fn http_rejects_an_expired_session() {
        let server = Arc::new(Mutex::new(server()));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let token = "a".repeat(64);
        let auth = format!("Bearer {token}");
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        })
        .to_string();
        let accepted = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &initialize, None),
        )
        .await;
        let session = http_session(&accepted).expect("initialize returns a session id");
        let expire = |sessions: &HttpSessions, session: &str| {
            let mut sessions = sessions.lock().unwrap();
            let expired = Instant::now()
                .checked_sub(MCP_SESSION_IDLE_TIMEOUT + Duration::from_secs(1))
                .unwrap();
            sessions.insert(session.to_string(), expired);
        };
        expire(&sessions, &session);
        let delete = format!(
            "DELETE /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: {auth}\r\nMcp-Session-Id: {session}\r\n\r\n"
        );
        let expired_delete = http_request(server.clone(), &token, sessions.clone(), &delete).await;
        assert!(
            expired_delete.starts_with("HTTP/1.1 404"),
            "{expired_delete}"
        );
        assert!(!sessions.lock().unwrap().contains_key(&session));

        let accepted = http_request(
            server.clone(),
            &token,
            sessions.clone(),
            &http_post(Some(&auth), &initialize, None),
        )
        .await;
        let session = http_session(&accepted).expect("initialize returns a new session id");
        expire(&sessions, &session);
        let list =
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}).to_string();
        let expired = http_request(
            server,
            &token,
            sessions,
            &http_post(Some(&auth), &list, Some(&session)),
        )
        .await;
        assert!(expired.starts_with("HTTP/1.1 404"), "{expired}");
    }

    #[tokio::test]
    async fn http_refuses_a_new_session_at_capacity() {
        let server = Arc::new(Mutex::new(server()));
        let sessions: HttpSessions = Arc::new(Mutex::new(HashMap::new()));
        let now = Instant::now();
        for index in 0..MAX_HTTP_SESSIONS {
            sessions
                .lock()
                .unwrap()
                .insert(format!("session-{index}"), now);
        }
        let token = "a".repeat(64);
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        })
        .to_string();
        let full = http_request(
            server,
            &token,
            sessions.clone(),
            &http_post(Some(&format!("Bearer {token}")), &initialize, None),
        )
        .await;
        assert!(full.starts_with("HTTP/1.1 503"), "{full}");
        assert!(http_session(&full).is_none(), "{full}");
        assert_eq!(sessions.lock().unwrap().len(), MAX_HTTP_SESSIONS);
    }

    #[test]
    fn initialize_and_list_tools() {
        let server = server();
        let initialized = request(
            &server,
            1,
            "initialize",
            json!({ "protocolVersion": "2025-06-18" }),
        );
        assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(initialized["result"]["serverInfo"]["name"], "baton");
        let listed = request(&server, 2, "tools/list", Value::Null);
        let names: Vec<_> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"baton_status"));
        assert!(names.contains(&"baton_doctor"));
        assert!(names.contains(&"baton_messages"));
        assert!(names.contains(&"baton_latest_diff"));
        assert!(names.contains(&"baton_processes"));
        assert!(names.contains(&"baton_orchestration_runs"));
        assert!(names.contains(&"baton_orchestration_report"));
        assert!(names.contains(&"baton_fork"));
        assert!(names.contains(&"baton_agents"));
        assert!(names.contains(&"baton_activity"));
        assert!(names.contains(&"baton_memories"));
        let fork_tool = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "baton_fork")
            .unwrap();
        assert!(fork_tool["inputSchema"]["properties"]["native"].is_object());
    }

    #[test]
    fn agents_are_a_read_only_view() {
        let server = server();
        server
            .store
            .add_subagent(
                &server.store.list_threads_for_path(&server.cwd).unwrap()[0].id,
                1,
                "claude",
                Some("toolu_1"),
                "Explore",
                Some("Find the parser"),
                Some("high"),
                "done",
                "2026-01-01T00:00:00Z",
                Some("2026-01-01T00:01:00Z"),
            )
            .unwrap();
        let agents = tool_json(&server, "baton_agents", json!({}));
        assert_eq!(agents["schema_version"], status::SCHEMA_VERSION);
        assert_eq!(agents["count"], 1);
        assert_eq!(agents["subagents"][0]["name"], "Explore");
        assert_eq!(agents["subagents"][0]["effort"], "high");
        assert_eq!(agents["subagents"][0]["status"], "done");
        assert_eq!(agents["subagents"][0]["call_id"], "toolu_1");
    }

    #[test]
    fn activity_and_memories_are_read_only_views() {
        let server = server();
        let activity = tool_json(&server, "baton_activity", json!({}));
        assert_eq!(activity["schema_version"], 1);
        assert_eq!(activity["count"], 1);
        assert_eq!(activity["turns"][0]["provider"], "codex");
        assert_eq!(activity["turns"][0]["phase"], "completed");
        assert_eq!(activity["turns"][0]["has_diff"], true);

        server
            .store
            .add_memory(
                "project",
                &crate::memory::project_key(&server.cwd.to_string_lossy()),
                "Use tabs",
            )
            .unwrap();
        let memories = tool_json(&server, "baton_memories", json!({}));
        assert_eq!(memories["count"], 1);
        assert_eq!(memories["memories"][0]["text"], "Use tabs");
        let all = tool_json(&server, "baton_memories", json!({ "all": true }));
        assert_eq!(all["count"], 1);
    }

    #[test]
    fn status_and_turns_use_the_thread_contract() {
        let server = server();
        let status = tool_json(&server, "baton_status", json!({}));
        assert_eq!(status["schema_version"], status::SCHEMA_VERSION);
        assert_eq!(status["provider"], "codex");
        assert_eq!(status["permission_mode"], "plan");
        assert_eq!(status["queue_count"], 1);
        let turns = tool_json(&server, "baton_turns", json!({}));
        assert_eq!(turns["count"], 1);
        assert_eq!(turns["turns"][0]["phase"], "completed");
    }

    #[test]
    fn status_resolves_the_pinned_profile_model_for_an_inherited_thread() {
        let server = server();
        std::fs::create_dir_all(&server.home).unwrap();
        std::fs::write(
            server.home.join("config.json"),
            r#"{"activeProfiles":{"codex":"personal"},"defaultModels":{"codex/work":"work-model","codex/personal":"personal-model"},"profiles":{"codex":{"work":{},"personal":{}}}}"#,
        )
        .unwrap();
        let thread = server
            .store
            .create_thread(NewThread {
                title: "pinned".into(),
                cwd: server.home.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        server
            .store
            .set_thread_profile(&thread.id, ProviderId::Codex, "work")
            .unwrap();
        assert_eq!(
            server.status_for(&thread).unwrap().model,
            "work-model",
            "a pinned thread reports its profile model, not the global active one"
        );
        let unpinned = server
            .store
            .create_thread(NewThread {
                title: "unpinned".into(),
                cwd: server.home.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        assert_eq!(
            server.status_for(&unpinned).unwrap().model,
            "personal-model",
            "an unpinned thread follows the global active profile"
        );
        let status = tool_json(&server, "baton_status", json!({"thread": thread.id}));
        assert_eq!(status["model"], "work-model", "{status}");
        let waited = tool_json(
            &server,
            "baton_wait",
            json!({"thread": thread.id, "timeout_seconds": 0.2}),
        );
        assert_eq!(waited["status"]["model"], "work-model", "{waited}");
        let listed = tool_json(&server, "baton_threads", json!({"all": true}));
        let row = listed["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["thread_id"] == thread.id)
            .expect("the pinned thread is listed");
        assert_eq!(row["model"], "work-model", "{row}");
    }

    #[test]
    fn wait_returns_at_once_when_the_latest_turn_is_terminal() {
        let server = server();
        let waited = tool_json(&server, "baton_wait", json!({ "timeout_seconds": 5 }));
        assert_eq!(waited["settled"], true);
        assert_eq!(waited["timed_out"], false);
        assert!(waited["waited_ms"].as_u64().unwrap() < 1_000, "{waited}");
        assert_eq!(waited["latest_turn"]["phase"], "completed");
        assert_eq!(waited["status"]["latest_turn"]["phase"], "completed");
    }

    #[test]
    fn wait_times_out_on_a_running_turn_and_refuses_a_zero_timeout() {
        let server = server();
        let thread = server.store.list_threads(None).unwrap().remove(0);
        server
            .store
            .start_turn_record(&thread.id, 2, ProviderId::Codex, Some("model-1"))
            .unwrap();

        let waited = tool_json(&server, "baton_wait", json!({ "timeout_seconds": 0.6 }));
        assert_eq!(waited["settled"], false);
        assert_eq!(waited["timed_out"], true);
        assert!(waited["waited_ms"].as_u64().unwrap() >= 500, "{waited}");
        assert_eq!(waited["latest_turn"]["phase"], "running");
        assert!(waited.get("next").is_none(), "{waited}");
        assert!(waited.get("wake").is_none(), "{waited}");
        assert!(waited["status"]["last_error_class"].is_null());
        assert!(waited["status"]["usage_limit_reset_at"].is_null());

        let refused = tool_json(&server, "baton_wait", json!({ "timeout_seconds": 0 }));
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("positive number"),
            "{refused}"
        );
    }

    #[test]
    fn status_reports_a_failure_class_and_usage_limit_reset() {
        let server = server();
        let thread = server.store.list_threads(None).unwrap().remove(0);
        server
            .store
            .start_turn_record(&thread.id, 2, ProviderId::Codex, Some("model-1"))
            .unwrap();
        server
            .store
            .finish_turn_record(
                &thread.id,
                2,
                crate::types::TurnPhase::Failed,
                Some("usage limit reached; resets at 2030-01-02T03:04:05Z"),
            )
            .unwrap();
        let status = tool_json(&server, "baton_status", json!({"thread": thread.id}));
        assert_eq!(status["last_error_class"], "usage_limit", "{status}");
        assert_eq!(
            status["usage_limit_reset_at"], "2030-01-02T03:04:05.000Z",
            "{status}"
        );
        let listed = tool_json(&server, "baton_threads", json!({"all": true}));
        let row = listed["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["thread_id"] == thread.id)
            .expect("the failed thread is listed");
        assert_eq!(row["last_error_class"], "usage_limit", "{row}");
        assert_eq!(
            row["usage_limit_reset_at"], "2030-01-02T03:04:05.000Z",
            "{row}"
        );
        let waited = tool_json(
            &server,
            "baton_wait",
            json!({"thread": thread.id, "timeout_seconds": 0.1}),
        );
        assert_eq!(waited["settled"], true, "{waited}");
        assert_eq!(
            waited["status"]["last_error_class"], "usage_limit",
            "{waited}"
        );
        assert_eq!(
            waited["status"]["usage_limit_reset_at"], "2030-01-02T03:04:05.000Z",
            "{waited}"
        );
        assert!(waited.get("next").is_none(), "{waited}");
        assert!(waited.get("wake").is_none(), "{waited}");

        server
            .store
            .start_turn_record(&thread.id, 3, ProviderId::Codex, Some("model-1"))
            .unwrap();
        server
            .store
            .finish_turn_record(
                &thread.id,
                3,
                crate::types::TurnPhase::Failed,
                Some("usage limit reached"),
            )
            .unwrap();
        server
            .store
            .set_profile_cooldown(ProviderId::Codex, "", "2031-02-03T04:05:06Z")
            .unwrap();
        let cooldown = tool_json(&server, "baton_status", json!({"thread": thread.id}));
        assert_eq!(cooldown["last_error_class"], "usage_limit", "{cooldown}");
        assert_eq!(
            cooldown["usage_limit_reset_at"], "2031-02-03T04:05:06.000Z",
            "{cooldown}"
        );

        server
            .store
            .start_turn_record(&thread.id, 4, ProviderId::Codex, Some("model-1"))
            .unwrap();
        server
            .store
            .finish_turn_record(
                &thread.id,
                4,
                crate::types::TurnPhase::Failed,
                Some("request timed out"),
            )
            .unwrap();
        let transport = tool_json(&server, "baton_status", json!({"thread": thread.id}));
        assert_eq!(
            transport["last_error_class"], "transport_error",
            "{transport}"
        );
        assert!(transport["usage_limit_reset_at"].is_null(), "{transport}");

        server
            .store
            .start_turn_record(&thread.id, 5, ProviderId::Codex, Some("model-1"))
            .unwrap();
        server
            .store
            .finish_turn_record(&thread.id, 5, crate::types::TurnPhase::Completed, None)
            .unwrap();
        let completed = tool_json(&server, "baton_status", json!({"thread": thread.id}));
        assert!(completed["last_error_class"].is_null(), "{completed}");
        assert!(completed["usage_limit_reset_at"].is_null(), "{completed}");

        let (is_error, payload) =
            tool_result(&server, "baton_status", json!({"thread": "thread:missing"}));
        assert!(is_error);
        assert_eq!(payload["error"], "Thread thread:missing was not found.");
    }

    #[test]
    fn default_status_keeps_newest_thread_when_older_is_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let store = BatonStore::memory().unwrap();
        let older = store
            .create_thread(NewThread {
                title: "older".into(),
                cwd: cwd.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let newer = store
            .create_thread(NewThread {
                title: "newer".into(),
                cwd: cwd.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store.set_thread_pinned(&older.id, true).unwrap();
        let server = McpServer::new(store, dir.path().to_path_buf(), cwd);
        let status = tool_json(&server, "baton_status", json!({}));
        assert_eq!(status["thread_id"], newer.id);
    }

    #[test]
    fn messages_queue_and_diff_are_readable() {
        let server = server();
        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        let messages = tool_json(&server, "baton_messages", json!({ "limit": 2 }));
        assert_eq!(messages["count"], 2);
        assert_eq!(messages["messages"][0]["role"], "assistant");
        let diff = tool_json(&server, "baton_latest_diff", json!({}));
        assert!(diff["diff"].as_str().unwrap().contains("diff --git"));
        let found = tool_json(&server, "baton_search", json!({ "query": "world" }));
        assert_eq!(found["count"], 1);
        assert_eq!(found["results"][0]["role"], "assistant");
        let cleared = tool_json(&server, "baton_queue", json!({ "clear": true }));
        assert_eq!(cleared["cleared"], true);
        assert_eq!(cleared["count"], 0);
        let audit = crate::audit::list(&server.store, 10).unwrap();
        assert_eq!(audit[0].action, "queue.clear");
        assert_eq!(audit[0].actor, "mcp_stdio");
        assert_eq!(audit[0].confirmation, "stdio_spawner");
        assert_eq!(audit[0].thread_id.as_deref(), Some(thread_id.as_str()));
    }

    #[test]
    fn messages_include_a_published_live_reply() {
        let server = server();
        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        let before = tool_json(&server, "baton_messages", json!({}));
        assert!(before["live"].is_null());

        server
            .store
            .set_live_reply(&thread_id, "partial answer")
            .unwrap();
        let during = tool_json(&server, "baton_messages", json!({}));
        assert_eq!(during["live"]["text"], "partial answer");
        assert_eq!(during["live"]["streaming"], true);
        assert_eq!(during["live"]["provider"], "codex");
        assert_eq!(during["live"]["turn"], 1);
        assert_eq!(during["live"]["model"], "model-1");

        server.store.clear_live_reply(&thread_id).unwrap();
        let after = tool_json(&server, "baton_messages", json!({}));
        assert!(after["live"].is_null());
    }

    #[test]
    fn messages_page_back_through_compacted_history() {
        let server = server();
        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        assert_eq!(
            server
                .store
                .compact_thread(&thread_id, "earlier transcript summary")
                .unwrap(),
            2
        );
        for (turn, role, text) in [
            (3, "user", "after one"),
            (3, "assistant", "after two"),
            (4, "user", "after three"),
        ] {
            server
                .store
                .add_message(&thread_id, turn, role, Some("codex"), Some("model-1"), text)
                .unwrap();
        }

        let first = tool_json(&server, "baton_messages", json!({ "limit": 2 }));
        assert_eq!(first["count"], 2);
        assert_eq!(first["has_more"], true);
        assert_eq!(first["messages"][0]["text"], "after two");
        assert_eq!(first["messages"][1]["text"], "after three");
        let cursor = first["next_before"].as_i64().unwrap();
        assert_eq!(first["messages"][0]["id"], cursor);

        let second = tool_json(
            &server,
            "baton_messages",
            json!({ "limit": 2, "before": cursor }),
        );
        assert_eq!(second["count"], 2);
        assert_eq!(second["has_more"], true);
        assert_eq!(second["messages"][0]["text"], "earlier transcript summary");
        assert_eq!(second["messages"][1]["text"], "after one");
        let cursor = second["next_before"].as_i64().unwrap();

        let third = tool_json(
            &server,
            "baton_messages",
            json!({ "limit": 2, "before": cursor }),
        );
        assert_eq!(third["count"], 1);
        assert_eq!(third["has_more"], false);
        assert_eq!(third["next_before"], Value::Null);
        assert_eq!(third["messages"][0]["text"], "compact");
    }

    #[test]
    fn messages_keep_the_live_reply_on_the_newest_page_and_reject_a_bad_cursor() {
        let server = server();
        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        server
            .store
            .set_live_reply(&thread_id, "partial answer")
            .unwrap();
        let newest = tool_json(&server, "baton_messages", json!({}));
        assert_eq!(newest["live"]["text"], "partial answer");
        let older = tool_json(&server, "baton_messages", json!({ "before": 2 }));
        assert!(
            older["live"].is_null(),
            "older pages do not carry the live reply"
        );

        for bad in [
            json!({ "before": 0 }),
            json!({ "before": -3 }),
            json!({ "before": "3" }),
        ] {
            let (is_error, payload) = tool_result(&server, "baton_messages", bad);
            assert!(is_error);
            assert!(payload["error"]
                .as_str()
                .unwrap()
                .contains("positive message id"));
        }
        server.store.clear_live_reply(&thread_id).unwrap();
    }

    #[test]
    fn resolve_thread_rejects_an_ambiguous_prefix() {
        let server = server();
        let second = server
            .store
            .create_thread(NewThread {
                title: "second".into(),
                cwd: server.cwd.to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        let error = server.resolve_thread(Some("")).unwrap_err().to_string();
        assert!(error.contains("ambiguous"), "{error}");
        let exact = server.resolve_thread(Some(&second.id)).unwrap();
        assert_eq!(exact.id, second.id);
        let missing = server
            .resolve_thread(Some("thread:missing"))
            .unwrap_err()
            .to_string();
        assert_eq!(missing, "Thread thread:missing was not found.");
    }

    #[test]
    fn an_http_mutation_is_audited_as_mcp_http() {
        let server = server().with_http();
        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        let sent = tool_json(&server, "baton_send", json!({ "text": "http follow up" }));
        assert_eq!(sent["queued"], true, "{sent}");
        let audit = crate::audit::list(&server.store, 10).unwrap();
        let row = audit
            .iter()
            .find(|event| event.action == "queue.add")
            .expect("the queue.add row");
        assert_eq!(row.actor, crate::audit::MCP_HTTP_ACTOR);
        assert_eq!(row.confirmation, crate::audit::MCP_HTTP_CONFIRMATION);
        assert_eq!(row.thread_id.as_deref(), Some(thread_id.as_str()));
    }

    #[test]
    fn send_queues_a_follow_up_with_an_audit_row() {
        let server = server();
        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        let sent = tool_json(&server, "baton_send", json!({ "text": "second follow up" }));
        assert_eq!(sent["queued"], true);
        assert_eq!(sent["count"], 2);
        assert_eq!(
            server.store.list_queued_messages(&thread_id).unwrap(),
            vec!["follow up".to_string(), "second follow up".to_string()]
        );
        let audit = crate::audit::list(&server.store, 10).unwrap();
        assert_eq!(audit[0].action, "queue.add");
        assert_eq!(audit[0].actor, "mcp_stdio");
        assert_eq!(audit[0].scope, crate::audit::OPERATE_SCOPE);
        assert_eq!(audit[0].thread_id.as_deref(), Some(thread_id.as_str()));
        assert!(!audit[0].payload_digest.contains("second follow up"));

        let empty = tool_json(&server, "baton_send", json!({ "text": "  " }));
        assert!(empty["error"].as_str().unwrap().contains("empty"));
        assert_eq!(
            server.store.list_queued_messages(&thread_id).unwrap().len(),
            2
        );

        server.store.archive_thread(&thread_id).unwrap();
        let archived = tool_json(
            &server,
            "baton_send",
            json!({ "thread": thread_id, "text": "third follow up" }),
        );
        assert!(
            archived["error"].as_str().unwrap().contains("archived"),
            "{archived}"
        );
        assert_eq!(
            server.store.list_queued_messages(&thread_id).unwrap().len(),
            2
        );
    }

    #[test]
    fn baton_threads_lists_archived_threads_only_when_asked() {
        let server = server();
        let thread = server.store.list_threads(None).unwrap().remove(0);
        let open = server
            .store
            .create_thread(crate::store::NewThread {
                title: "still active".into(),
                cwd: thread.cwd.clone(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("model-1".into()),
            })
            .unwrap();
        server.store.archive_thread(&thread.id).unwrap();
        let active = tool_json(&server, "baton_threads", json!({}));
        assert_eq!(active["count"], 1, "{active}");
        assert_eq!(active["threads"][0]["thread_id"], open.id);
        assert!(active["threads"][0].get("archived_at").is_none());
        let archived = tool_json(&server, "baton_threads", json!({ "archived": true }));
        assert_eq!(archived["count"], 1, "{archived}");
        assert_eq!(archived["threads"][0]["thread_id"], thread.id);
        assert!(
            archived["threads"][0]["archived_at"].is_string(),
            "{archived}"
        );
        let all = tool_json(
            &server,
            "baton_threads",
            json!({ "all": true, "archived": true }),
        );
        assert_eq!(all["count"], 1, "{all}");
        assert_eq!(all["threads"][0]["thread_id"], thread.id);
    }

    #[test]
    fn baton_send_wait_returns_when_the_queue_drains_and_the_turn_settles() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let db = home.join("baton.sqlite");
        let store = BatonStore::open(&db).unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "wait".into(),
                cwd: cwd.display().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        let server = McpServer::new(store, home.clone(), cwd);
        let thread_id = thread.id.clone();
        let worker_db = db.clone();
        let worker = std::thread::spawn(move || {
            let store = BatonStore::open(&worker_db).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                let queued = store.list_queued_messages(&thread_id).unwrap();
                if queued.iter().any(|message| message == "wait for me") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // Hold the queued turn briefly so the waiter cannot observe the
            // settled state before it sees the message it is waiting on.
            std::thread::sleep(Duration::from_millis(150));
            store.pop_queued_message(&thread_id).unwrap();
            store
                .finish_turn_record(&thread_id, 1, crate::types::TurnPhase::Completed, None)
                .unwrap();
        });
        let (error, value) = tool_result(
            &server,
            "baton_send",
            json!({ "text": "wait for me", "wait": true, "timeout_seconds": 5 }),
        );
        worker.join().unwrap();
        assert!(!error, "{value}");
        assert_eq!(value["settled"], true, "{value}");
        assert_eq!(value["timed_out"], false, "{value}");
        assert!(value["waited_ms"].as_u64().unwrap_or(0) >= 100, "{value}");
    }

    #[test]
    fn baton_wait_reloads_the_goal_status_after_waiting() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let db = home.join("baton.sqlite");
        let store = BatonStore::open(&db).unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "wait goal".into(),
                cwd: cwd.display().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_goal(&thread.id, Some("ship it"), false)
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        let server = McpServer::new(store, home.clone(), cwd);
        let thread_id = thread.id.clone();
        let worker_db = db.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let store = BatonStore::open(&worker_db).unwrap();
            store
                .set_thread_goal_status(
                    &thread_id,
                    Some("ship it"),
                    crate::types::GoalStatus::Complete,
                )
                .unwrap();
            store
                .finish_turn_record(&thread_id, 1, crate::types::TurnPhase::Completed, None)
                .unwrap();
        });
        let waited = tool_json(
            &server,
            "baton_wait",
            json!({ "thread": thread.id, "timeout_seconds": 5 }),
        );
        worker.join().unwrap();
        assert_eq!(waited["settled"], true, "{waited}");
        assert_eq!(waited["status"]["goal_status"], "complete", "{waited}");
    }

    #[test]
    fn baton_send_wait_reloads_the_goal_status_after_waiting() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let db = home.join("baton.sqlite");
        let store = BatonStore::open(&db).unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "send goal".into(),
                cwd: cwd.display().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .set_thread_goal(&thread.id, Some("ship it"), false)
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        let server = McpServer::new(store, home.clone(), cwd);
        let thread_id = thread.id.clone();
        let worker_db = db.clone();
        let worker = std::thread::spawn(move || {
            let store = BatonStore::open(&worker_db).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                let queued = store.list_queued_messages(&thread_id).unwrap();
                if queued.iter().any(|message| message == "wait for the goal") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            store
                .set_thread_goal_status(
                    &thread_id,
                    Some("ship it"),
                    crate::types::GoalStatus::Complete,
                )
                .unwrap();
            store.pop_queued_message(&thread_id).unwrap();
            store
                .finish_turn_record(&thread_id, 1, crate::types::TurnPhase::Completed, None)
                .unwrap();
        });
        let (error, value) = tool_result(
            &server,
            "baton_send",
            json!({ "text": "wait for the goal", "wait": true, "timeout_seconds": 5 }),
        );
        worker.join().unwrap();
        assert!(!error, "{value}");
        assert_eq!(value["settled"], true, "{value}");
        assert_eq!(value["status"]["goal_status"], "complete", "{value}");
    }

    #[test]
    fn baton_send_wait_reports_a_timeout_with_the_turn_still_running() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "timeout".into(),
                cwd: cwd.display().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        let server = McpServer::new(store, home, cwd);
        let (error, value) = tool_result(
            &server,
            "baton_send",
            json!({ "text": "never drains", "wait": true, "timeout_seconds": 0.2 }),
        );
        assert!(!error, "{value}");
        assert_eq!(value["settled"], false, "{value}");
        assert_eq!(value["timed_out"], true, "{value}");
        assert!(value["waited_ms"].as_u64().unwrap_or(0) >= 150, "{value}");
    }

    fn write_registry(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("tokens.json");
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        path
    }

    fn digest(token: &str) -> String {
        format!("{:x}", Sha256::digest(token.as_bytes()))
    }

    #[test]
    fn token_registry_reads_scopes_and_projects() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        let body = format!(
            r#"{{"tokens":[
                {{"label":"dashboard","sha256":"{}","scope":"read"}},
                {{"label":"agent","sha256":"{}","scope":"operate","projects":["{}"]}}
            ]}}"#,
            digest("read-token-000000000000000000000000"),
            digest("operate-token-00000000000000000000000"),
            inside.display()
        );
        let registry = TokenRegistry::read(&write_registry(dir.path(), &body)).unwrap();
        assert_eq!(registry.len(), 2);
        let read = registry
            .authorize("read-token-000000000000000000000000")
            .unwrap();
        assert_eq!(read.label, "dashboard");
        assert_eq!(read.scope, McpScope::Read);
        assert!(read.projects.is_empty());
        let operate = registry
            .authorize("operate-token-00000000000000000000000")
            .unwrap();
        assert_eq!(operate.scope, McpScope::Operate);
        assert_eq!(
            operate.projects,
            vec![inside.canonicalize().unwrap().to_string_lossy().to_string()]
        );
        assert!(registry.authorize("other-token").is_none());
    }

    #[test]
    fn token_registry_refuses_duplicate_labels_and_digests() {
        let dir = tempfile::tempdir().unwrap();
        let one = digest("same-token-00000000000000000000000000");
        let duplicate_label = format!(
            r#"{{"tokens":[{{"label":"same","sha256":"{one}","scope":"read"}},{{"label":"same","sha256":"{}","scope":"read"}}]}}"#,
            digest("other-token-0000000000000000000000000")
        );
        let error = TokenRegistry::read(&write_registry(dir.path(), &duplicate_label))
            .unwrap_err()
            .to_string();
        assert!(error.contains("repeats label"), "{error}");
        let duplicate_digest = format!(
            r#"{{"tokens":[{{"label":"one","sha256":"{one}","scope":"read"}},{{"label":"two","sha256":"{one}","scope":"operate"}}]}}"#
        );
        let error = TokenRegistry::read(&write_registry(dir.path(), &duplicate_digest))
            .unwrap_err()
            .to_string();
        assert!(error.contains("repeats a token digest"), "{error}");
    }

    #[test]
    fn token_registry_requires_a_scope_and_a_hex_digest() {
        let dir = tempfile::tempdir().unwrap();
        let missing_scope = format!(
            r#"{{"tokens":[{{"label":"one","sha256":"{}"}}]}}"#,
            digest("token-000000000000000000000000000000")
        );
        let error = TokenRegistry::read(&write_registry(dir.path(), &missing_scope))
            .unwrap_err()
            .to_string();
        assert!(error.contains("needs scope"), "{error}");
        let short = r#"{"tokens":[{"label":"one","sha256":"abcd","scope":"read"}]}"#;
        let error = TokenRegistry::read(&write_registry(dir.path(), short))
            .unwrap_err()
            .to_string();
        assert!(error.contains("64 hex characters"), "{error}");
    }

    fn grant(label: &str, scope: McpScope, projects: Vec<String>) -> TokenGrant {
        TokenGrant {
            label: label.to_string(),
            scope,
            projects,
            digest: [0u8; 32],
        }
    }

    #[test]
    fn a_read_grant_hides_and_refuses_mutations() {
        let server = server();
        let read = grant("dashboard", McpScope::Read, Vec::new());
        let listed = server
            .handle_with(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                Some(&read),
            )
            .unwrap();
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(!names.contains(&"baton_fork"), "{names:?}");
        let call = server
            .handle_with(
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{"name":"baton_fork","arguments":{"thread":"x"}}}),
                Some(&read),
            )
            .unwrap();
        assert_eq!(call["error"]["code"], -32003);
        let operate = grant("agent", McpScope::Operate, Vec::new());
        let listed = server
            .handle_with(
                json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
                Some(&operate),
            )
            .unwrap();
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"baton_fork"), "{names:?}");
        assert!(!names.contains(&"baton_orchestration_settle"), "{names:?}");
    }

    #[test]
    fn a_grant_project_list_overrides_the_server_list() {
        let server = server();
        let outside = tempfile::tempdir().unwrap();
        let restricted = grant(
            "outside",
            McpScope::Operate,
            vec![outside.path().to_string_lossy().to_string()],
        );
        let thread = server
            .store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let error = server
            .require_thread_project(&thread, &restricted.projects)
            .unwrap_err()
            .to_string();
        assert!(error.contains("outside the allowed projects"), "{error}");
    }

    #[test]
    fn read_only_scope_hides_fork_and_refuses_mutations() {
        let server = server().read_only();
        let tools = request(&server, 1, "tools/list", json!({}));
        let names = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert!(!names.contains(&"baton_fork"));
        assert!(!names.contains(&"baton_send"));
        assert!(!names.contains(&"baton_orchestration_settle"));
        assert!(names.contains(&"baton_queue"));

        let init = request(&server, 2, "initialize", json!({}));
        assert!(init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("read-only"));

        let status = tool_json(&server, "baton_status", json!({}));
        let thread_id = status["thread_id"].as_str().unwrap().to_string();
        assert_eq!(
            server.store.list_queued_messages(&thread_id).unwrap().len(),
            1
        );
        let refused = request(
            &server,
            3,
            "tools/call",
            json!({ "name": "baton_queue", "arguments": { "clear": true } }),
        );
        assert_eq!(refused["error"]["code"], -32003);
        assert_eq!(
            server.store.list_queued_messages(&thread_id).unwrap().len(),
            1
        );

        let fork = request(
            &server,
            4,
            "tools/call",
            json!({ "name": "baton_fork", "arguments": {} }),
        );
        assert_eq!(fork["error"]["code"], -32003);
        let send = request(
            &server,
            5,
            "tools/call",
            json!({ "name": "baton_send", "arguments": { "text": "blocked" } }),
        );
        assert_eq!(send["error"]["code"], -32003);
        let settle = request(
            &server,
            6,
            "tools/call",
            json!({
                "name": "baton_orchestration_settle",
                "arguments": { "run": "run-1", "status": "cancelled" }
            }),
        );
        assert_eq!(settle["error"]["code"], -32003);
        assert_eq!(server.store.list_threads(None).unwrap().len(), 1);
        assert_eq!(
            server.store.list_queued_messages(&thread_id).unwrap().len(),
            1
        );
        assert!(crate::audit::list(&server.store, 10).unwrap().is_empty());

        let queue = tool_json(&server, "baton_queue", json!({}));
        assert_eq!(queue["count"], 1);
    }

    #[test]
    fn client_notice_names_the_live_host_in_the_initialize_instructions() {
        let notice = "The store is owned by the live host pid 42 (started now), so this server is read-only. Use baton attach against the host for mutations.";
        let hosted = server().read_only().with_client_notice(notice.to_string());
        let init = request(&hosted, 1, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains(notice), "{instructions}");
        let tools = request(&hosted, 2, "tools/list", json!({}));
        let names = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert!(!names.contains(&"baton_fork"));
        assert!(!names.contains(&"baton_send"));

        let writable = request(&server(), 3, "initialize", json!({}));
        assert!(!writable["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("live host pid"));
    }

    #[test]
    fn allowlist_limits_the_callable_tools() {
        let server = server()
            .with_allowed_tools(vec!["baton_status".to_string(), "baton_queue".to_string()]);
        let tools = request(&server, 1, "tools/list", json!({}));
        let names = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["baton_status", "baton_queue"]);

        let init = request(&server, 2, "initialize", json!({}));
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("baton_status"));
        assert!(instructions.contains("baton_queue"));

        let status = tool_json(&server, "baton_status", json!({}));
        assert_eq!(status["provider"], "codex");
        let refused = request(
            &server,
            3,
            "tools/call",
            json!({ "name": "baton_turns", "arguments": {} }),
        );
        assert_eq!(refused["error"]["code"], -32003);
        let fork = request(
            &server,
            4,
            "tools/call",
            json!({ "name": "baton_fork", "arguments": {} }),
        );
        assert_eq!(fork["error"]["code"], -32003);
        assert_eq!(server.store.list_threads(None).unwrap().len(), 1);
        assert!(crate::audit::list(&server.store, 10).unwrap().is_empty());

        let queue = tool_json(&server, "baton_queue", json!({}));
        assert_eq!(queue["count"], 1);
    }

    #[test]
    fn known_tool_names_match_the_tool_list() {
        let names = known_tool_names();
        let descriptors = tool_descriptors(McpAccess::ReadWrite)
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect::<Vec<_>>();
        assert_eq!(names, descriptors);
        assert_eq!(names.len(), 20);
        assert!(names.contains(&"baton_fork".to_string()));
        assert!(names.contains(&"baton_send".to_string()));
        assert!(names.contains(&"baton_orchestration_settle".to_string()));
        assert!(names.contains(&"baton_orchestration_start".to_string()));
        assert!(names.contains(&"baton_orchestration_wait".to_string()));
    }

    #[test]
    fn doctor_reports_provider_readiness() {
        let server = server();
        let doctor = tool_json(&server, "baton_doctor", json!({}));
        assert_eq!(doctor["schema_version"], crate::doctor::SCHEMA_VERSION);
        assert_eq!(doctor["db"]["thread_count"], 1);
        assert!(doctor["providers"].as_array().unwrap().len() >= 6);
        assert_eq!(doctor["processes"].as_array().unwrap().len(), 0);
        assert!(doctor["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|provider| provider["provider"] == "codex"));
    }

    #[test]
    fn processes_report_tracked_provider_servers() {
        let server = server();
        server
            .store
            .record_provider_process(&ProviderProcess {
                pid: u32::MAX,
                provider: ProviderId::OpenCode,
                port: Some(41234),
                command: "baton-test-process",
                process_start: None,
                cwd: "/work",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: None,
            })
            .unwrap();
        let processes = tool_json(&server, "baton_processes", json!({}));
        assert_eq!(processes["schema_version"], status::SCHEMA_VERSION);
        assert_eq!(processes["count"], 1);
        assert_eq!(processes["processes"][0]["provider"], "opencode");
        assert_eq!(processes["processes"][0]["process_alive"], false);
        assert_eq!(processes["processes"][0]["command_matches"], false);
    }

    fn seed_running_orchestration(server: &McpServer) {
        server
            .store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-settle-1",
                "settle me",
                ProviderId::Codex,
                "model-1",
                Some("one worker"),
                r#"{"summary":"one worker","tasks":[{"title":"worker","provider":"codex","prompt":"do it"}]}"#,
                false,
            ))
            .unwrap();
        server
            .store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-settle-1",
                run_id: "run-settle-1",
                position: 1,
                title: "worker",
                provider: &ProviderId::Codex.into(),
                model: "model-1",
                prompt: "do it",
                worktree_path: None,
                branch: None,
                commit_sha: None,
                thread_id: None,
                status: "running",
                text: None,
                error: None,
                created_at: "2026-12-02T00:00:00Z",
                finished_at: None,
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
    }

    #[test]
    fn orchestration_settle_closes_open_tasks_and_audits() {
        let server = server();
        seed_running_orchestration(&server);
        let settled = tool_json(
            &server,
            "baton_orchestration_settle",
            json!({ "run": "run-settle", "status": "cancelled" }),
        );
        assert_eq!(settled["run_id"], "run-settle-1");
        assert_eq!(settled["status"], "cancelled");
        assert_eq!(settled["tasks_settled"], 1);
        let events = crate::audit::list(&server.store, 10).unwrap();
        let event = events
            .iter()
            .find(|event| event.action == "orchestration.settle")
            .expect("the settle writes its audit row");
        assert_eq!(event.actor, crate::audit::MCP_STDIO_ACTOR);
        assert_eq!(event.target.as_deref(), Some("run-settle-1"));
    }

    #[test]
    fn orchestration_settle_refuses_completed_on_open_work() {
        let server = server();
        seed_running_orchestration(&server);
        let response = request(
            &server,
            9,
            "tools/call",
            json!({
                "name": "baton_orchestration_settle",
                "arguments": { "run": "run-settle", "status": "completed" }
            }),
        );
        assert_eq!(response["result"]["isError"], true, "{response}");
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("completed"), "{text}");
        let events = crate::audit::list(&server.store, 10).unwrap();
        assert!(!events
            .iter()
            .any(|event| event.action == "orchestration.settle"));
    }

    #[test]
    fn orchestration_runs_and_reports_are_readable() {
        let server = server();
        let plan = r#"{"summary":"one worker","tasks":[{"title":"worker","provider":"codex","prompt":"do it"}]}"#;
        server
            .store
            .create_orchestration_run(&NewOrchestrationRun::new(
                "run-mcp-1234",
                "read orchestration",
                ProviderId::Codex,
                "model-1",
                Some("one worker"),
                plan,
                false,
            ))
            .unwrap();
        server
            .store
            .add_orchestration_task(&NewOrchestrationTask {
                id: "task-mcp-1",
                run_id: "run-mcp-1234",
                position: 1,
                title: "worker",
                provider: &ProviderId::Codex.into(),
                model: "model-1",
                prompt: "do it",
                worktree_path: Some("/tmp/worktree"),
                branch: Some("baton/run-mcp/worker"),
                commit_sha: Some("abc123"),
                thread_id: Some("thread-mcp"),
                status: "completed",
                text: Some("done"),
                error: None,
                created_at: "2026-11-13T00:00:00Z",
                finished_at: Some("2026-11-13T00:00:01Z"),
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        server
            .store
            .finish_orchestration_run("run-mcp-1234", "completed")
            .unwrap();

        let runs = tool_json(&server, "baton_orchestration_runs", json!({}));
        assert_eq!(runs["schema_version"], orchestrate::SCHEMA_VERSION);
        assert_eq!(runs["count"], 1);
        assert_eq!(runs["runs"][0]["run_id"], "run-mcp-1234");
        assert_eq!(runs["runs"][0]["status"], "completed");
        assert_eq!(runs["runs"][0]["task_count"], 1);
        assert_eq!(runs["runs"][0]["completed"], 1);

        let report = tool_json(
            &server,
            "baton_orchestration_report",
            json!({ "run": "run-mcp" }),
        );
        assert_eq!(report["schema_version"], orchestrate::SCHEMA_VERSION);
        assert_eq!(report["run_id"], "run-mcp-1234");
        assert_eq!(report["tasks"][0]["commit"], "abc123");
        assert_eq!(report["tasks"][0]["thread_id"], "thread-mcp");

        server
            .store
            .archive_orchestration_run("run-mcp-1234")
            .unwrap();
        let visible = tool_json(&server, "baton_orchestration_runs", json!({}));
        assert_eq!(visible["count"], 0);
        let all = tool_json(&server, "baton_orchestration_runs", json!({ "all": true }));
        assert_eq!(all["count"], 1);

        let missing = tool_json(
            &server,
            "baton_orchestration_report",
            json!({ "run": "does-not-exist" }),
        );
        assert!(
            missing["error"]
                .as_str()
                .unwrap_or("")
                .contains("no orchestration run"),
            "missing report error: {missing}"
        );
    }

    #[test]
    fn fork_without_a_turn_skips_an_unanswered_tail() {
        let server = server();
        let source = tool_json(&server, "baton_status", json!({}));
        let source_id = source["thread_id"].as_str().unwrap().to_string();
        server
            .store
            .add_message(
                &source_id,
                2,
                "user",
                Some("codex"),
                Some("model-1"),
                "failed tail prompt",
            )
            .unwrap();
        server
            .store
            .start_turn_record(&source_id, 2, ProviderId::Codex, Some("model-1"))
            .unwrap();
        server
            .store
            .finish_turn_record(
                &source_id,
                2,
                crate::types::TurnPhase::Failed,
                Some("fixture failure"),
            )
            .unwrap();

        let forked = tool_json(
            &server,
            "baton_fork",
            json!({ "thread": source_id, "title": "mcp cutoff" }),
        );
        assert_eq!(forked["through_turn"], 1);
        let messages = tool_json(
            &server,
            "baton_messages",
            json!({ "thread": forked["thread_id"], "limit": 20 }),
        );
        let rows = messages["messages"].as_array().unwrap();
        assert!(rows.iter().all(|row| row["text"] != "failed tail prompt"));
        let expected_digest = crate::audit::payload_digest(&json!({
            "source_thread_id": source_id,
            "title": "mcp cutoff",
            "through_turn": 1,
            "native": false,
        }))
        .unwrap();
        let audit = crate::audit::list(&server.store, 10).unwrap();
        assert_eq!(audit[0].action, "thread.fork");
        assert_eq!(audit[0].payload_digest, expected_digest);
    }

    #[test]
    fn native_fork_refuses_an_opencode_tail_it_cannot_cut() {
        let server = server();
        let source = tool_json(&server, "baton_status", json!({}));
        let source_id = source["thread_id"].as_str().unwrap().to_string();
        server
            .store
            .set_thread_provider(
                &source_id,
                crate::types::ProviderKey::parse("opencode").unwrap(),
                None,
            )
            .unwrap();
        server
            .store
            .add_message(
                &source_id,
                2,
                "user",
                Some("opencode"),
                None,
                "failed tail prompt",
            )
            .unwrap();
        server
            .store
            .start_turn_record(&source_id, 2, ProviderId::OpenCode, None)
            .unwrap();
        server
            .store
            .finish_turn_record(
                &source_id,
                2,
                crate::types::TurnPhase::Failed,
                Some("fixture failure"),
            )
            .unwrap();

        let (is_error, error) = tool_result(
            &server,
            "baton_fork",
            json!({ "thread": source_id, "title": "native cutoff", "native": true }),
        );
        assert!(is_error, "{error}");
        assert!(
            error["error"]
                .as_str()
                .unwrap_or("")
                .contains("native fork keeps the whole session"),
            "{error}"
        );
    }

    #[test]
    fn native_fork_refuses_an_opencode_cutoff_from_another_provider() {
        let server = server();
        let source = tool_json(&server, "baton_status", json!({}));
        let source_id = source["thread_id"].as_str().unwrap().to_string();
        server
            .store
            .set_thread_provider(
                &source_id,
                crate::types::ProviderKey::parse("opencode").unwrap(),
                None,
            )
            .unwrap();
        server
            .store
            .upsert_provider_session(
                &source_id,
                ProviderId::OpenCode,
                "fake-opencode-session",
                Some("model-1".into()),
                None,
            )
            .unwrap();

        let (is_error, error) = tool_result(
            &server,
            "baton_fork",
            json!({ "thread": source_id, "title": "opencode mismatch", "native": true }),
        );
        assert!(is_error, "{error}");
        let message = error["error"].as_str().unwrap_or("");
        assert!(
            message.contains("turn 1 ran on codex")
                && message.contains("active provider is opencode"),
            "{error}"
        );
    }

    #[test]
    fn native_fork_does_not_apply_the_whole_session_guard_to_claude() {
        let server = server();
        let source = tool_json(&server, "baton_status", json!({}));
        let source_id = source["thread_id"].as_str().unwrap().to_string();
        server
            .store
            .set_thread_provider(
                &source_id,
                crate::types::ProviderKey::parse("claude").unwrap(),
                None,
            )
            .unwrap();
        server
            .store
            .add_message(
                &source_id,
                2,
                "user",
                Some("claude"),
                None,
                "failed tail prompt",
            )
            .unwrap();
        server
            .store
            .start_turn_record(&source_id, 2, ProviderId::Claude, None)
            .unwrap();
        server
            .store
            .finish_turn_record(
                &source_id,
                2,
                crate::types::TurnPhase::Failed,
                Some("fixture failure"),
            )
            .unwrap();

        let (is_error, error) = tool_result(
            &server,
            "baton_fork",
            json!({ "thread": source_id, "title": "claude native", "native": true }),
        );
        assert!(is_error, "{error}");
        assert!(
            error["error"]
                .as_str()
                .unwrap_or("")
                .contains("has no native fork"),
            "{error}"
        );
    }

    #[test]
    fn fork_creates_a_branch_through_a_completed_turn() {
        let server = server();
        let source = tool_json(&server, "baton_status", json!({}));
        let source_id = source["thread_id"].as_str().unwrap().to_string();
        let forked = tool_json(
            &server,
            "baton_fork",
            json!({ "thread": source_id, "turn": 1, "title": "mcp branch" }),
        );
        assert_eq!(forked["through_turn"], 1);
        assert_eq!(forked["source_thread_id"], source_id);
        assert_ne!(forked["thread_id"], source_id);
        assert_eq!(forked["title"], "mcp branch");
        let audit = crate::audit::list(&server.store, 10).unwrap();
        assert_eq!(audit[0].action, "thread.fork");
        assert_eq!(audit[0].actor, "mcp_stdio");
        assert_eq!(audit[0].confirmation, "stdio_spawner");
        assert_eq!(audit[0].thread_id.as_deref(), forked["thread_id"].as_str());
        let branch = tool_json(
            &server,
            "baton_status",
            json!({ "thread": forked["thread_id"].as_str().unwrap() }),
        );
        assert_eq!(branch["turn_count"], 1);
        assert_eq!(branch["latest_turn"]["phase"], "completed");
        let messages = tool_json(
            &server,
            "baton_messages",
            json!({ "thread": forked["thread_id"].as_str().unwrap(), "limit": 20 }),
        );
        assert_eq!(messages["count"], 3, "user, assistant, and diff rows copy");
    }

    #[test]
    fn notifications_have_no_response() {
        let server = server();
        assert!(server
            .handle(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .is_none());
    }
}
