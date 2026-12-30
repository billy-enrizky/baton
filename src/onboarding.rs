//! Zero-terminal harness onboarding: allowlisted sign-in and install jobs for
//! the browser surface. The extension names a built-in harness; the host owns
//! every command line, timeout, and output cap.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::git_workflow::ContainedChild;
use crate::types::ProviderId;

pub(crate) const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
pub(crate) const INSTALL_STEP_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);

const JOB_RETENTION_SECS: i64 = 30 * 60;
const MAX_JOB_RECORDS: usize = 64;
const MAX_JOB_LINES: usize = 40;
const MAX_JOB_LINE_CHARS: usize = 320;
const MAX_JOB_OUTPUT_BYTES: usize = 32 * 1024;
const RAW_LINE_BYTES: usize = 4096;
const JOB_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_URL_LENGTH: usize = 2048;

const DOWNLOAD_PS1: &str = r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072
$url = $env:BATON_ONBOARD_URL
$dest = $env:BATON_ONBOARD_DEST
if ([string]::IsNullOrWhiteSpace($url) -or [string]::IsNullOrWhiteSpace($dest)) { throw 'Missing download target.' }
if (-not $url.StartsWith('https://')) { throw 'The download link must use HTTPS.' }
Invoke-WebRequest -Uri $url -OutFile $dest -UseBasicParsing
if (-not (Test-Path -LiteralPath $dest)) { throw 'The download did not finish.' }
"#;

const UNPACK_PS1: &str = r#"$ErrorActionPreference = 'Stop'
$zip = $env:BATON_ONBOARD_ZIP
$tmp = $env:BATON_ONBOARD_TMP
$dest = $env:BATON_ONBOARD_EXE
if ([string]::IsNullOrWhiteSpace($zip) -or [string]::IsNullOrWhiteSpace($tmp) -or [string]::IsNullOrWhiteSpace($dest)) { throw 'Missing unpack paths.' }
if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force }
Expand-Archive -LiteralPath $zip -DestinationPath $tmp -Force
$exe = Get-ChildItem -LiteralPath $tmp -Filter 'opencode.exe' -Recurse -File | Select-Object -First 1
if ($null -eq $exe) { throw 'The OpenCode download did not contain opencode.exe.' }
$parent = Split-Path -Parent $dest
if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
Copy-Item -LiteralPath $exe.FullName -Destination $dest -Force
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl JobState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        }
    }

    pub(crate) fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobKind {
    Login,
    Install,
}

impl JobKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Install => "install",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallPlatform {
    MacOs,
    Windows,
    Linux,
    Other,
}

impl InstallPlatform {
    pub(crate) fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }

    pub(crate) fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }

    fn is_known(self) -> bool {
        matches!(self, Self::MacOs | Self::Windows | Self::Linux)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptShell {
    Bash,
    Sh,
    PowerShellFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallAction {
    Fetch {
        url: &'static str,
        dest: PathBuf,
    },
    RunScript {
        shell: ScriptShell,
        script: PathBuf,
        env: &'static [(&'static str, &'static str)],
    },
    ExpandZip {
        archive: PathBuf,
        dir: PathBuf,
        exe_name: &'static str,
        dest: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StepOutcome {
    Exited { code: Option<i32>, success: bool },
    TimedOut,
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone)]
pub(crate) struct JobSnapshot {
    pub(crate) id: String,
    pub(crate) kind: JobKind,
    pub(crate) provider: ProviderId,
    pub(crate) profile: Option<String>,
    pub(crate) state: JobState,
    pub(crate) started_at: i64,
    pub(crate) finished_at: Option<i64>,
    pub(crate) oauth_url: Option<String>,
    pub(crate) device_code: Option<String>,
    pub(crate) message: String,
    pub(crate) hint: String,
    pub(crate) exit_code: Option<i32>,
    pub(crate) lines: Vec<String>,
    pub(crate) steps: Vec<String>,
    pub(crate) step_index: usize,
    pub(crate) installed: Option<bool>,
    pub(crate) path: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) output_bytes: usize,
}

pub(crate) struct JobRecord {
    pub(crate) snapshot: JobSnapshot,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) finalized: bool,
    /// True while one caller is writing the terminal audit row. Concurrent
    /// status polls and the start response must not write it twice.
    pub(crate) finalizing: bool,
    pub(crate) grant_id: String,
    pub(crate) environment: String,
}

pub(crate) type JobHandle = Arc<Mutex<JobRecord>>;

pub(crate) struct TerminalJob {
    pub(crate) snapshot: JobSnapshot,
    pub(crate) grant_id: String,
    pub(crate) environment: String,
}

#[derive(Default)]
pub(crate) struct JobRegistry {
    jobs: HashMap<String, JobHandle>,
}

impl JobRegistry {
    fn prune(&mut self, now: i64) {
        self.jobs.retain(|_, handle| {
            let record = handle.lock().unwrap();
            match record.snapshot.finished_at {
                Some(finished) => now - finished < JOB_RETENTION_SECS,
                None => true,
            }
        });
        if self.jobs.len() > MAX_JOB_RECORDS {
            let mut completed: Vec<(i64, String)> = self
                .jobs
                .iter()
                .filter_map(|(id, handle)| {
                    let record = handle.lock().unwrap();
                    record
                        .snapshot
                        .finished_at
                        .map(|finished| (finished, id.clone()))
                })
                .collect();
            completed.sort_unstable();
            let excess = self.jobs.len().saturating_sub(MAX_JOB_RECORDS);
            for (_, id) in completed.into_iter().take(excess) {
                self.jobs.remove(&id);
            }
        }
    }

    pub(crate) fn insert(&mut self, record: JobRecord) -> JobHandle {
        self.prune(record.snapshot.started_at);
        let id = record.snapshot.id.clone();
        let handle = Arc::new(Mutex::new(record));
        self.jobs.insert(id, handle.clone());
        handle
    }

    pub(crate) fn get(&mut self, job_id: &str) -> Option<JobHandle> {
        self.prune(unix_now());
        self.jobs.get(job_id).cloned()
    }

    fn running_for_provider(&self, kind: JobKind, provider: ProviderId) -> Option<JobHandle> {
        self.jobs
            .values()
            .find(|handle| {
                let record = handle.lock().unwrap();
                record.snapshot.kind == kind
                    && record.snapshot.provider == provider
                    && record.snapshot.state == JobState::Running
            })
            .cloned()
    }

    fn running_login(&self, provider: ProviderId, profile: &str) -> Option<JobHandle> {
        self.jobs
            .values()
            .find(|handle| {
                let record = handle.lock().unwrap();
                record.snapshot.kind == JobKind::Login
                    && record.snapshot.provider == provider
                    && record.snapshot.state == JobState::Running
                    && record.snapshot.profile.as_deref() == Some(profile)
            })
            .cloned()
    }
}

fn global_registry() -> &'static Mutex<JobRegistry> {
    static REGISTRY: OnceLock<Mutex<JobRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(JobRegistry::default()))
}

pub(crate) fn with_registry<T>(f: impl FnOnce(&mut JobRegistry) -> T) -> T {
    let mut guard = global_registry().lock().unwrap();
    f(&mut guard)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn snapshot(handle: &JobHandle) -> JobSnapshot {
    handle.lock().unwrap().snapshot.clone()
}

pub(crate) fn snapshot_json(snapshot: &JobSnapshot) -> Value {
    json!({
        "job_id": snapshot.id,
        "kind": snapshot.kind.as_str(),
        "provider": snapshot.provider.as_str(),
        "profile": snapshot.profile,
        "state": snapshot.state.as_str(),
        "oauth_url": snapshot.oauth_url,
        "device_code": snapshot.device_code,
        "message": snapshot.message,
        "hint": snapshot.hint,
        "exit_code": snapshot.exit_code,
        "lines": snapshot.lines,
        "steps": snapshot.steps,
        "step_index": snapshot.step_index,
        "installed": snapshot.installed,
        "path": snapshot.path,
        "version": snapshot.version,
        "started_at": snapshot.started_at,
        "finished_at": snapshot.finished_at,
    })
}

pub(crate) fn cancel(handle: &JobHandle) -> JobSnapshot {
    let mut record = handle.lock().unwrap();
    record.cancel.store(true, Ordering::Relaxed);
    if record.snapshot.state == JobState::Running {
        let message = match record.snapshot.kind {
            JobKind::Login => "Sign-in cancelled.",
            JobKind::Install => "Installation cancelled.",
        };
        record.snapshot.state = JobState::Cancelled;
        record.snapshot.finished_at = Some(unix_now());
        record.snapshot.message = message.to_string();
        record.snapshot.hint.clear();
        if record.snapshot.kind == JobKind::Install {
            record.snapshot.installed = Some(false);
        }
    }
    record.snapshot.clone()
}

pub(crate) fn begin_finalization(handle: &JobHandle) -> Option<TerminalJob> {
    let mut record = handle.lock().unwrap();
    if !record.snapshot.state.is_terminal() || record.finalized || record.finalizing {
        return None;
    }
    record.finalizing = true;
    Some(TerminalJob {
        snapshot: record.snapshot.clone(),
        grant_id: record.grant_id.clone(),
        environment: record.environment.clone(),
    })
}

pub(crate) fn abort_finalization(handle: &JobHandle) {
    handle.lock().unwrap().finalizing = false;
}

pub(crate) fn mark_finalized(handle: &JobHandle) {
    let mut record = handle.lock().unwrap();
    record.finalized = true;
    record.finalizing = false;
}

fn finish_job(
    handle: &JobHandle,
    state: JobState,
    message: impl Into<String>,
    hint: impl Into<String>,
    exit_code: Option<i32>,
) -> bool {
    let mut record = handle.lock().unwrap();
    if record.snapshot.state != JobState::Running {
        return false;
    }
    record.snapshot.state = state;
    record.snapshot.finished_at = Some(unix_now());
    record.snapshot.message = message.into();
    record.snapshot.hint = hint.into();
    record.snapshot.exit_code = exit_code;
    if record.snapshot.kind == JobKind::Install {
        record.snapshot.installed = Some(state == JobState::Succeeded);
    }
    true
}

fn cancel_worker(handle: &JobHandle, message: &str) {
    let mut record = handle.lock().unwrap();
    if record.snapshot.state == JobState::Running {
        record.snapshot.state = JobState::Cancelled;
        record.snapshot.finished_at = Some(unix_now());
        record.snapshot.message = message.to_string();
        record.snapshot.hint.clear();
        if record.snapshot.kind == JobKind::Install {
            record.snapshot.installed = Some(false);
        }
    }
}

fn record_line(handle: &JobHandle, raw: &str) {
    let full = sanitize_output_text(raw);
    if full.is_empty() {
        return;
    }
    let mut record = handle.lock().unwrap();
    if record.snapshot.state != JobState::Running {
        return;
    }
    if record.snapshot.kind == JobKind::Login {
        let url = extract_https_url(&full);
        let device = extract_device_code(&full);
        if let Some(url) = url.as_deref() {
            if record.snapshot.oauth_url.is_none() {
                record.snapshot.oauth_url = Some(url.to_string());
            }
            if record.snapshot.device_code.is_none() {
                record.snapshot.device_code = device_code_from_url(url);
            }
        }
        if record.snapshot.device_code.is_none() {
            if let Some(code) = device {
                record.snapshot.device_code = Some(code);
            }
        }
        if record.snapshot.oauth_url.is_some() {
            record.snapshot.message = if record.snapshot.device_code.is_some() {
                "Enter the code in your browser to finish signing in.".to_string()
            } else {
                "Finish signing in in your browser.".to_string()
            };
        }
    }
    if full.starts_with('{') {
        return;
    }
    let clean: String = full.chars().take(MAX_JOB_LINE_CHARS).collect();
    let bytes = clean.len();
    if record.snapshot.output_bytes.saturating_add(bytes) > MAX_JOB_OUTPUT_BYTES {
        return;
    }
    record.snapshot.output_bytes += bytes;
    if record.snapshot.lines.len() >= MAX_JOB_LINES {
        record.snapshot.lines.remove(0);
    }
    record.snapshot.lines.push(clean);
}

fn sanitize_output_text(raw: &str) -> String {
    let stripped = crate::sanitize::strip_terminal_sequences(raw);
    let cleaned = crate::sanitize::sanitize_terminal_text(&stripped);
    cleaned.trim().to_string()
}

#[cfg(test)]
pub(crate) fn sanitize_output_line(raw: &str) -> String {
    sanitize_output_text(raw)
        .chars()
        .take(MAX_JOB_LINE_CHARS)
        .collect()
}

fn valid_https_url(candidate: &str) -> bool {
    if candidate.len() > MAX_URL_LENGTH
        || candidate
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(candidate) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
}

fn url_terminator(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '"' | '\'' | '<' | '>' | '`' | '\\' | ')' | ']' | '}' | ',' | ';'
        )
}

/// Finds the first HTTPS URL in a sanitized line. Anything that is not a plain
/// `https://host/...` URL is ignored.
pub(crate) fn extract_https_url(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(offset) = lower[search_from..].find("https://") {
        let start = search_from + offset;
        let mut end = start + "https://".len();
        while end < text.len() {
            let ch = text[end..].chars().next()?;
            if url_terminator(ch) {
                break;
            }
            end += ch.len_utf8();
        }
        let candidate = text[start..end].trim_end_matches(|ch: char| {
            matches!(ch, '.' | ':' | '!' | '?' | ')' | ']' | '}' | ',' | ';')
        });
        if candidate.len() > "https://".len() && valid_https_url(candidate) {
            return Some(candidate.to_string());
        }
        search_from = if end > start { end } else { start + 1 };
        if search_from >= lower.len() || !text.is_char_boundary(search_from) {
            break;
        }
    }
    None
}

fn valid_device_code(code: &str) -> bool {
    let mut parts = code.split('-');
    let (Some(first), Some(second), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let shaped = |part: &str| {
        (4..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    shaped(first) && shaped(second)
}

pub(crate) fn device_code_from_url(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    for (key, value) in parsed.query_pairs() {
        if key == "user_code" && valid_device_code(&value) {
            return Some(value.into_owned().to_ascii_uppercase());
        }
    }
    None
}

/// Finds a device code shown as `Enter code: XXXX-XXXX`, a standalone
/// `XXXX-XXXX` token, or inside prose. URL tokens are removed first so a
/// `user_code=` query is read from [`device_code_from_url`] instead.
pub(crate) fn extract_device_code(text: &str) -> Option<String> {
    let scrubbed: String = text
        .split_whitespace()
        .filter(|token| !token.to_ascii_lowercase().contains("://"))
        .collect::<Vec<_>>()
        .join(" ");
    let lower = scrubbed.to_ascii_lowercase();
    if let Some(index) = lower.find("enter code") {
        let rest = scrubbed[index + "enter code".len()..].trim_start_matches(|ch: char| {
            ch == ':' || ch == '-' || ch == '>' || ch.is_whitespace()
        });
        if let Some(token) = rest.split_whitespace().next() {
            let token = token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-');
            if valid_device_code(token) {
                return Some(token.to_ascii_uppercase());
            }
        }
    }
    for token in scrubbed.split_whitespace() {
        let token = token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-');
        if valid_device_code(token) {
            return Some(token.to_ascii_uppercase());
        }
    }
    None
}

/// The host-side argv for a harness's official subscription sign-in. The
/// extension cannot supply any part of it.
pub(crate) fn login_argv(provider: ProviderId) -> Option<Vec<&'static str>> {
    match provider {
        ProviderId::Antigravity => None,
        // Without a provider and method the CLI opens an interactive picker. The
        // browser method skips the picker and prints the sign-in URL.
        ProviderId::OpenCode => Some(vec![
            "opencode",
            "auth",
            "login",
            "--pure",
            "-p",
            "openai",
            "-m",
            "ChatGPT Pro/Plus (browser)",
        ]),
        _ => crate::cli::login_command(provider),
    }
}

fn provider_name(provider: ProviderId) -> &'static str {
    crate::host_catalog::provider_label(provider)
}

struct InstallRecipe {
    name: &'static str,
    package_name: &'static str,
    description: &'static str,
    source_url: &'static str,
    install_dir: &'static str,
    shell: ScriptShell,
    steps: Vec<&'static str>,
    prerequisites: Vec<&'static str>,
    env: &'static [(&'static str, &'static str)],
    archive: bool,
    supported: bool,
    unsupported_reason: &'static str,
}

fn install_recipe(provider: ProviderId, platform: InstallPlatform, arch: &str) -> InstallRecipe {
    let windows = platform.is_windows();
    let (name, package_name, description, unix_url, shell, windows_url, unix_dir, windows_dir, env) =
        match provider {
            ProviderId::Claude => (
                "Claude Code",
                "Claude Code",
                "Runs Claude with your Claude subscription.",
                "https://claude.ai/install.sh",
                ScriptShell::Bash,
                "https://claude.ai/install.ps1",
                "~/.local/bin",
                "%USERPROFILE%\\.local\\bin",
                &[][..],
            ),
            ProviderId::Codex => (
                "Codex",
                "Codex",
                "Runs Codex with your ChatGPT subscription.",
                "https://chatgpt.com/codex/install.sh",
                ScriptShell::Sh,
                "https://chatgpt.com/codex/install.ps1",
                "~/.local/bin",
                "%LOCALAPPDATA%\\Programs\\OpenAI\\Codex\\bin",
                &[("CODEX_NON_INTERACTIVE", "1")][..],
            ),
            ProviderId::Cursor => (
                "Cursor",
                "Cursor CLI",
                "Runs Cursor models with your Cursor account.",
                "https://cursor.com/install",
                ScriptShell::Bash,
                "https://cursor.com/install?win32=true",
                "~/.local/bin",
                "%LOCALAPPDATA%\\cursor-agent",
                &[][..],
            ),
            ProviderId::Grok => (
                "Grok",
                "Grok CLI",
                "Runs Grok with your xAI account.",
                "https://x.ai/cli/unified/install.sh",
                ScriptShell::Bash,
                "https://x.ai/cli/unified/install.ps1",
                "~/.local/bin",
                "%USERPROFILE%\\.grok\\bin",
                &[][..],
            ),
            ProviderId::OpenCode => (
                "OpenCode",
                "OpenCode",
                "Runs models from the providers you sign in to.",
                "https://opencode.ai/v2/install",
                ScriptShell::Bash,
                "",
                "~/.opencode/bin",
                "%USERPROFILE%\\.opencode\\bin",
                &[][..],
            ),
            ProviderId::Antigravity => (
                "Antigravity",
                "Antigravity CLI",
                "Runs Gemini with your Google account.",
                "https://antigravity.google/cli/install.sh",
                ScriptShell::Bash,
                "https://antigravity.google/cli/install.ps1",
                "~/.local/bin",
                "%LOCALAPPDATA%\\agy\\bin",
                &[][..],
            ),
        };
    let mut supported = platform.is_known();
    let mut unsupported_reason = if supported {
        ""
    } else {
        "Automatic install is available on macOS, Windows, and Linux."
    };
    let mut source_url = if windows { windows_url } else { unix_url };
    let mut archive = false;
    if windows && provider == ProviderId::OpenCode {
        match arch {
            "x86_64" => {
                source_url =
                    "https://opencode.ai/update/api/latest/cli/opencode/opencode-windows-x64.zip";
                archive = true;
            }
            "aarch64" => {
                source_url =
                    "https://opencode.ai/update/api/latest/cli/opencode/opencode-windows-arm64.zip";
                archive = true;
            }
            _ => {
                supported = false;
                unsupported_reason = "OpenCode publishes Windows builds for x64 and ARM64 only.";
                source_url = "https://opencode.ai/docs/";
            }
        }
    }
    if source_url.is_empty() {
        source_url = "https://opencode.ai/docs/";
    }
    let steps = if archive {
        vec!["Download OpenCode", "Unpack OpenCode", "Verify OpenCode"]
    } else {
        vec![
            "Download the installer",
            "Run the installer",
            "Verify the install",
        ]
    };
    let prerequisites = if windows {
        vec!["powershell"]
    } else {
        let shell_tool = match shell {
            ScriptShell::Sh => "sh",
            _ => "bash",
        };
        let mut prereqs = vec!["curl", shell_tool];
        if provider == ProviderId::OpenCode {
            prereqs.push("tar");
        }
        prereqs
    };
    InstallRecipe {
        name,
        package_name,
        description,
        source_url,
        install_dir: if windows { windows_dir } else { unix_dir },
        shell,
        steps,
        prerequisites,
        env,
        archive,
        supported,
        unsupported_reason,
    }
}

pub(crate) fn install_actions(
    provider: ProviderId,
    platform: InstallPlatform,
    arch: &str,
    work_dir: &Path,
    user_home: &Path,
) -> Vec<InstallAction> {
    let recipe = install_recipe(provider, platform, arch);
    if !recipe.supported {
        return Vec::new();
    }
    if platform.is_windows() {
        if recipe.archive {
            let archive = work_dir.join("opencode.zip");
            let dir = work_dir.join("opencode");
            let dest = user_home.join(".opencode").join("bin").join("opencode.exe");
            vec![
                InstallAction::Fetch {
                    url: recipe.source_url,
                    dest: archive.clone(),
                },
                InstallAction::ExpandZip {
                    archive,
                    dir,
                    exe_name: "opencode.exe",
                    dest,
                },
            ]
        } else {
            let script = work_dir.join("install.ps1");
            vec![
                InstallAction::Fetch {
                    url: recipe.source_url,
                    dest: script.clone(),
                },
                InstallAction::RunScript {
                    shell: ScriptShell::PowerShellFile,
                    script,
                    env: recipe.env,
                },
            ]
        }
    } else {
        let script = work_dir.join("install.sh");
        vec![
            InstallAction::Fetch {
                url: recipe.source_url,
                dest: script.clone(),
            },
            InstallAction::RunScript {
                shell: recipe.shell,
                script,
                env: recipe.env,
            },
        ]
    }
}

pub(crate) trait OnboardingBackend: Send + Sync {
    fn platform(&self) -> InstallPlatform;
    fn arch(&self) -> &'static str;
    fn find_executable(&self, name: &str) -> Option<PathBuf>;
    fn find_tool(&self, name: &str) -> Option<PathBuf>;
    fn probe_version(&self, executable: &Path) -> Option<String>;
    fn run_login(
        &self,
        provider: ProviderId,
        home: &Path,
        cancel: &AtomicBool,
        timeout: Duration,
        on_line: &mut dyn FnMut(&str),
    ) -> StepOutcome;
    fn run_action(
        &self,
        action: &InstallAction,
        work_dir: &Path,
        cancel: &AtomicBool,
        timeout: Duration,
        on_line: &mut dyn FnMut(&str),
    ) -> StepOutcome;
}

pub(crate) struct SystemBackend;

impl OnboardingBackend for SystemBackend {
    fn platform(&self) -> InstallPlatform {
        InstallPlatform::host()
    }

    fn arch(&self) -> &'static str {
        std::env::consts::ARCH
    }

    fn find_executable(&self, name: &str) -> Option<PathBuf> {
        crate::doctor::find_executable(name)
    }

    fn find_tool(&self, name: &str) -> Option<PathBuf> {
        system_tool(name)
    }

    fn probe_version(&self, executable: &Path) -> Option<String> {
        crate::doctor::probe_version_with_timeout(executable, VERIFY_TIMEOUT)
    }

    fn run_login(
        &self,
        provider: ProviderId,
        home: &Path,
        cancel: &AtomicBool,
        timeout: Duration,
        on_line: &mut dyn FnMut(&str),
    ) -> StepOutcome {
        system_login(provider, home, cancel, timeout, on_line)
    }

    fn run_action(
        &self,
        action: &InstallAction,
        work_dir: &Path,
        cancel: &AtomicBool,
        timeout: Duration,
        on_line: &mut dyn FnMut(&str),
    ) -> StepOutcome {
        system_action(action, work_dir, cancel, timeout, on_line)
    }
}

fn system_tool(name: &str) -> Option<PathBuf> {
    if name == "powershell" {
        return crate::doctor::find_executable("powershell")
            .or_else(|| crate::doctor::find_executable("pwsh"))
            .or_else(windows_powershell_path);
    }
    if let Some(found) = crate::doctor::find_executable(name) {
        return Some(found);
    }
    #[cfg(unix)]
    {
        for dir in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
            let candidate = Path::new(dir).join(name);
            if crate::doctor::is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    #[cfg(not(unix))]
    {
        for key in ["SystemRoot", "windir"] {
            let Some(root) = std::env::var_os(key) else {
                continue;
            };
            for suffix in ["", ".exe"] {
                let candidate = PathBuf::from(&root)
                    .join("System32")
                    .join(format!("{name}{suffix}"));
                if crate::doctor::is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn windows_powershell_path() -> Option<PathBuf> {
    for key in ["SystemRoot", "windir"] {
        let Some(root) = std::env::var_os(key) else {
            continue;
        };
        let candidate = PathBuf::from(root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if crate::doctor::is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn augmented_path() -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut entries: Vec<PathBuf> = std::env::split_paths(&current).collect();
    #[cfg(unix)]
    for dir in ["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        let path = PathBuf::from(dir);
        if !entries.iter().any(|entry| entry == &path) {
            entries.push(path);
        }
    }
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = PathBuf::from(root);
            for dir in [
                root.join("System32"),
                root.join("System32").join("WindowsPowerShell").join("v1.0"),
                root,
            ] {
                if !entries.iter().any(|entry| entry == &dir) {
                    entries.push(dir);
                }
            }
        }
    }
    std::env::join_paths(entries).unwrap_or(current)
}

fn try_send_line(sender: &mpsc::SyncSender<String>, text: String) -> bool {
    match sender.try_send(text) {
        Ok(()) | Err(mpsc::TrySendError::Full(_)) => true,
        Err(mpsc::TrySendError::Disconnected(_)) => false,
    }
}

fn spawn_line_reader<R: Read + Send + 'static>(mut reader: R, sender: mpsc::SyncSender<String>) {
    std::thread::spawn(move || {
        let mut line = Vec::new();
        let mut overflow = false;
        let mut chunk = [0u8; 2048];
        loop {
            let count = match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => count,
                Err(_) => break,
            };
            for &byte in &chunk[..count] {
                match byte {
                    b'\n' => {
                        if !line.is_empty() && !overflow {
                            let text = String::from_utf8_lossy(&line).into_owned();
                            if !try_send_line(&sender, text) {
                                return;
                            }
                        }
                        line.clear();
                        overflow = false;
                    }
                    b'\r' => {}
                    _ => {
                        if line.len() < RAW_LINE_BYTES {
                            line.push(byte);
                        } else {
                            overflow = true;
                        }
                    }
                }
            }
        }
        if !line.is_empty() && !overflow {
            let text = String::from_utf8_lossy(&line).into_owned();
            let _ = try_send_line(&sender, text);
        }
    });
}

fn run_streaming_command(
    mut command: Command,
    label: &str,
    cancel: &AtomicBool,
    timeout: Duration,
    on_line: &mut dyn FnMut(&str),
) -> StepOutcome {
    let mut child = match ContainedChild::spawn(&mut command, label) {
        Ok(child) => child,
        Err(error) => return StepOutcome::Failed(format!("Could not start {label}: {error}")),
    };
    let (sender, receiver) = mpsc::sync_channel::<String>(64);
    if let Some(stdout) = child.take_stdout() {
        spawn_line_reader(stdout, sender.clone());
    }
    if let Some(stderr) = child.take_stderr() {
        spawn_line_reader(stderr, sender.clone());
    }
    drop(sender);
    let started = Instant::now();
    let mut status = None;
    let mut outcome = None;
    loop {
        for _ in 0..64 {
            match receiver.try_recv() {
                Ok(line) => on_line(&line),
                Err(_) => break,
            }
        }
        if cancel.load(Ordering::Relaxed) {
            child.kill_tree();
            outcome = Some(StepOutcome::Cancelled);
            break;
        }
        if started.elapsed() >= timeout {
            child.kill_tree();
            outcome = Some(StepOutcome::TimedOut);
            break;
        }
        match child.try_wait() {
            Ok(Some(finished)) => {
                status = Some(finished);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                child.kill_tree();
                outcome = Some(StepOutcome::Failed(format!(
                    "Could not wait for {label}: {error}"
                )));
                break;
            }
        }
        match receiver.recv_timeout(JOB_POLL_INTERVAL) {
            Ok(line) => on_line(&line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(JOB_POLL_INTERVAL);
            }
        }
    }
    let drain_deadline = Instant::now() + Duration::from_millis(1000);
    loop {
        let now = Instant::now();
        if now >= drain_deadline {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            outcome = Some(StepOutcome::Cancelled);
            break;
        }
        if started.elapsed() >= timeout {
            outcome = Some(StepOutcome::TimedOut);
            break;
        }
        match receiver.recv_timeout((drain_deadline - now).min(Duration::from_millis(100))) {
            Ok(line) => on_line(&line),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // The immediate child can exit while a descendant still holds the pipes.
    // Keep the process-tree ownership until both streams close, then stop any
    // remaining descendants before reporting success.
    if outcome.is_none() {
        loop {
            match receiver.try_recv() {
                Ok(line) => on_line(&line),
                Err(mpsc::TryRecvError::Empty) => {
                    child.kill_tree();
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }
    outcome.unwrap_or_else(|| match status {
        Some(status) => StepOutcome::Exited {
            code: status.code(),
            success: status.success(),
        },
        None => StepOutcome::Failed(format!("{label} ended without a status")),
    })
}

fn system_login(
    provider: ProviderId,
    home: &Path,
    cancel: &AtomicBool,
    timeout: Duration,
    on_line: &mut dyn FnMut(&str),
) -> StepOutcome {
    if provider == ProviderId::Antigravity {
        let Some(binary) = system_tool("agy") else {
            return StepOutcome::Failed("Antigravity is not installed yet.".to_string());
        };
        return match crate::antigravity_profile::login_with_binary_observable(
            home, &binary, cancel, timeout, on_line,
        ) {
            crate::antigravity_profile::AcpLoginOutcome::SignedIn(_) => StepOutcome::Exited {
                code: Some(0),
                success: true,
            },
            crate::antigravity_profile::AcpLoginOutcome::Cancelled => StepOutcome::Cancelled,
            crate::antigravity_profile::AcpLoginOutcome::TimedOut => StepOutcome::TimedOut,
            crate::antigravity_profile::AcpLoginOutcome::Failed(message) => {
                StepOutcome::Failed(message)
            }
        };
    }
    let Some(argv) = login_argv(provider) else {
        return StepOutcome::Failed(format!(
            "{} has no terminal sign-in.",
            provider_name(provider)
        ));
    };
    let Some(program) = system_tool(argv[0]) else {
        return StepOutcome::Failed(format!("{} is not installed yet.", provider_name(provider)));
    };
    let mut command = Command::new(&program);
    command.args(&argv[1..]);
    for name in crate::cli::login_env_removals(provider) {
        command.env_remove(name);
    }
    if provider == ProviderId::Codex {
        let codex_home = crate::paths::codex_global_home();
        let _ = std::fs::create_dir_all(&codex_home);
        command.env("CODEX_HOME", &codex_home);
    }
    command
        .env("PATH", augmented_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    run_streaming_command(command, "the sign-in", cancel, timeout, on_line)
}

fn system_action(
    action: &InstallAction,
    work_dir: &Path,
    cancel: &AtomicBool,
    timeout: Duration,
    on_line: &mut dyn FnMut(&str),
) -> StepOutcome {
    match action {
        InstallAction::Fetch { url, dest } => {
            if InstallPlatform::host().is_windows() {
                let Some(powershell) = system_tool("powershell") else {
                    return StepOutcome::Failed(
                        "PowerShell is required to download the installer.".to_string(),
                    );
                };
                let script = work_dir.join("baton-download.ps1");
                if let Err(error) = std::fs::write(&script, DOWNLOAD_PS1) {
                    return StepOutcome::Failed(format!(
                        "Could not prepare the download script: {error}"
                    ));
                }
                let mut command = Command::new(&powershell);
                command
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                    ])
                    .arg(&script);
                command
                    .env("BATON_ONBOARD_URL", url)
                    .env("BATON_ONBOARD_DEST", dest)
                    .env("PATH", augmented_path())
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                return match run_streaming_command(
                    command,
                    "the download",
                    cancel,
                    timeout,
                    on_line,
                ) {
                    StepOutcome::Exited { success: true, .. } if dest.is_file() => {
                        StepOutcome::Exited {
                            code: Some(0),
                            success: true,
                        }
                    }
                    StepOutcome::Exited { success: true, .. } => {
                        StepOutcome::Failed("The download did not finish.".to_string())
                    }
                    other => other,
                };
            }
            let Some(curl) = system_tool("curl") else {
                return StepOutcome::Failed(
                    "curl is required to download the installer.".to_string(),
                );
            };
            let mut command = Command::new(&curl);
            command
                .args([
                    "-fsSL",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--connect-timeout",
                    "15",
                    "--max-time",
                    "300",
                ])
                .arg("-o")
                .arg(dest)
                .arg(url)
                .env("PATH", augmented_path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match run_streaming_command(command, "the download", cancel, timeout, on_line) {
                StepOutcome::Exited { success: true, .. } if dest.is_file() => {
                    StepOutcome::Exited {
                        code: Some(0),
                        success: true,
                    }
                }
                StepOutcome::Exited { success: true, .. } => {
                    StepOutcome::Failed("The download did not finish.".to_string())
                }
                other => other,
            }
        }
        InstallAction::RunScript { shell, script, env } => {
            let tool = match shell {
                ScriptShell::Bash => "bash",
                ScriptShell::Sh => "sh",
                ScriptShell::PowerShellFile => "powershell",
            };
            let Some(program) = system_tool(tool) else {
                return StepOutcome::Failed(format!("{} is required to run the installer.", tool));
            };
            let mut command = Command::new(&program);
            match shell {
                ScriptShell::Bash | ScriptShell::Sh => {
                    command.arg(script);
                }
                ScriptShell::PowerShellFile => {
                    command
                        .args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-ExecutionPolicy",
                            "Bypass",
                            "-File",
                        ])
                        .arg(script);
                }
            }
            command
                .current_dir(work_dir)
                .env("PATH", augmented_path())
                .envs(env.iter().copied())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            run_streaming_command(command, "the installer", cancel, timeout, on_line)
        }
        InstallAction::ExpandZip {
            archive,
            dir,
            dest,
            exe_name,
        } => {
            if !InstallPlatform::host().is_windows() {
                return StepOutcome::Failed(
                    "This computer cannot unpack the Windows download.".to_string(),
                );
            }
            let Some(powershell) = system_tool("powershell") else {
                return StepOutcome::Failed(
                    "PowerShell is required to unpack OpenCode.".to_string(),
                );
            };
            let script = work_dir.join("baton-unpack.ps1");
            if let Err(error) = std::fs::write(&script, UNPACK_PS1) {
                return StepOutcome::Failed(format!("Could not prepare the unpack step: {error}"));
            }
            let mut command = Command::new(&powershell);
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&script);
            command
                .env("BATON_ONBOARD_ZIP", archive)
                .env("BATON_ONBOARD_TMP", dir)
                .env("BATON_ONBOARD_EXE", dest)
                .env("PATH", augmented_path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match run_streaming_command(command, "the unpack step", cancel, timeout, on_line) {
                StepOutcome::Exited { success: true, .. } if dest.is_file() => {
                    StepOutcome::Exited {
                        code: Some(0),
                        success: true,
                    }
                }
                StepOutcome::Exited { success: true, .. } => StepOutcome::Failed(format!(
                    "The OpenCode download did not contain {exe_name}."
                )),
                other => other,
            }
        }
    }
}

struct InstallPlan {
    name: &'static str,
    package_name: &'static str,
    description: &'static str,
    source_url: &'static str,
    install_dir: &'static str,
    steps: Vec<&'static str>,
    supported: bool,
    unsupported_reason: &'static str,
    installed: bool,
    path: Option<String>,
    version: Option<String>,
    prerequisites: Vec<(&'static str, bool)>,
    missing_prerequisites: Vec<&'static str>,
}

fn compute_plan(provider: ProviderId, backend: &dyn OnboardingBackend) -> InstallPlan {
    let platform = backend.platform();
    let recipe = install_recipe(provider, platform, backend.arch());
    let executable = backend.find_executable(provider.binary_name());
    let version = executable
        .as_deref()
        .and_then(|path| backend.probe_version(path));
    let mut prerequisites = Vec::new();
    let mut missing_prerequisites = Vec::new();
    for tool in &recipe.prerequisites {
        let present = backend.find_tool(tool).is_some();
        if !present {
            missing_prerequisites.push(*tool);
        }
        prerequisites.push((*tool, present));
    }
    InstallPlan {
        name: recipe.name,
        package_name: recipe.package_name,
        description: recipe.description,
        source_url: recipe.source_url,
        install_dir: recipe.install_dir,
        steps: recipe.steps,
        supported: recipe.supported,
        unsupported_reason: recipe.unsupported_reason,
        installed: version.is_some(),
        path: executable.map(|path| path.to_string_lossy().to_string()),
        version,
        prerequisites,
        missing_prerequisites,
    }
}

pub(crate) fn plan_json(provider: ProviderId, backend: &dyn OnboardingBackend) -> Value {
    let plan = compute_plan(provider, backend);
    let platform = backend.platform();
    let prerequisites: Vec<Value> = plan
        .prerequisites
        .iter()
        .map(|(name, present)| json!({"name": name, "present": present, "required": true}))
        .collect();
    json!({
        "provider": provider.as_str(),
        "name": plan.name,
        "package_name": plan.package_name,
        "description": plan.description,
        "os": platform.as_str(),
        "arch": backend.arch(),
        "supported": plan.supported,
        "unsupported_reason": plan.unsupported_reason,
        "installed": plan.installed,
        "path": plan.path,
        "version": plan.version,
        "binary": provider.binary_name(),
        "install_dir": plan.install_dir,
        "source_url": plan.source_url,
        "prerequisites": prerequisites,
        "missing_prerequisites": plan.missing_prerequisites,
        "steps": plan.steps,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartJobError {
    NotInstalled(String),
    Conflict(String),
}

fn new_login_record(
    id: String,
    provider: ProviderId,
    profile: &str,
    grant_id: &str,
    environment: &str,
) -> JobRecord {
    JobRecord {
        snapshot: JobSnapshot {
            id,
            kind: JobKind::Login,
            provider,
            profile: Some(profile.to_string()),
            state: JobState::Running,
            started_at: unix_now(),
            finished_at: None,
            oauth_url: None,
            device_code: None,
            message: "Waiting for you to finish signing in.".to_string(),
            hint: String::new(),
            exit_code: None,
            lines: Vec::new(),
            steps: Vec::new(),
            step_index: 0,
            installed: None,
            path: None,
            version: None,
            output_bytes: 0,
        },
        cancel: Arc::new(AtomicBool::new(false)),
        finalized: false,
        finalizing: false,
        grant_id: grant_id.to_string(),
        environment: environment.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn new_install_record(
    provider: ProviderId,
    grant_id: &str,
    environment: &str,
    state: JobState,
    message: String,
    hint: String,
    installed: bool,
    path: Option<String>,
    version: Option<String>,
    steps: Vec<String>,
) -> JobRecord {
    let finished = state.is_terminal();
    JobRecord {
        snapshot: JobSnapshot {
            id: format!("job-{}", uuid::Uuid::new_v4()),
            kind: JobKind::Install,
            provider,
            profile: None,
            state,
            started_at: unix_now(),
            finished_at: finished.then(unix_now),
            oauth_url: None,
            device_code: None,
            message,
            hint,
            exit_code: None,
            lines: Vec::new(),
            steps,
            step_index: 0,
            installed: Some(installed),
            path,
            version,
            output_bytes: 0,
        },
        cancel: Arc::new(AtomicBool::new(false)),
        finalized: false,
        finalizing: false,
        grant_id: grant_id.to_string(),
        environment: environment.to_string(),
    }
}

pub(crate) fn create_login_job(
    registry: &mut JobRegistry,
    provider: ProviderId,
    profile: &str,
    grant_id: &str,
    environment: &str,
    backend: &dyn OnboardingBackend,
) -> Result<(JobHandle, bool), StartJobError> {
    if backend.find_executable(provider.binary_name()).is_none() {
        return Err(StartJobError::NotInstalled(format!(
            "{} is not installed yet. Install it first, then sign in.",
            provider_name(provider)
        )));
    }
    if let Some(existing) = registry.running_login(provider, profile) {
        return Ok((existing, false));
    }
    if registry
        .running_for_provider(JobKind::Login, provider)
        .is_some()
    {
        return Err(StartJobError::Conflict(format!(
            "A sign-in for {} is already running.",
            provider_name(provider)
        )));
    }
    let id = format!("job-{}", uuid::Uuid::new_v4());
    let record = new_login_record(id, provider, profile, grant_id, environment);
    Ok((registry.insert(record), true))
}

pub(crate) fn create_install_job(
    registry: &mut JobRegistry,
    provider: ProviderId,
    grant_id: &str,
    environment: &str,
    backend: &dyn OnboardingBackend,
) -> (JobHandle, bool) {
    if let Some(existing) = registry.running_for_provider(JobKind::Install, provider) {
        return (existing, false);
    }
    let plan = compute_plan(provider, backend);
    let steps: Vec<String> = plan.steps.iter().map(|step| step.to_string()).collect();
    if plan.installed {
        let record = new_install_record(
            provider,
            grant_id,
            environment,
            JobState::Succeeded,
            format!("{} is already installed.", plan.name),
            String::new(),
            true,
            plan.path,
            plan.version,
            steps,
        );
        return (registry.insert(record), false);
    }
    if !plan.supported {
        let record = new_install_record(
            provider,
            grant_id,
            environment,
            JobState::Failed,
            format!(
                "{} cannot be installed automatically on this computer.",
                plan.name
            ),
            plan.unsupported_reason.to_string(),
            false,
            None,
            None,
            steps,
        );
        return (registry.insert(record), false);
    }
    if !plan.missing_prerequisites.is_empty() {
        let missing = plan.missing_prerequisites.join(", ");
        let record = new_install_record(
            provider,
            grant_id,
            environment,
            JobState::Failed,
            format!(
                "{} needs {} before it can be installed.",
                plan.name, missing
            ),
            format!("Install {missing}, then try again."),
            false,
            None,
            None,
            steps,
        );
        return (registry.insert(record), false);
    }
    let record = new_install_record(
        provider,
        grant_id,
        environment,
        JobState::Running,
        format!("Installing {}.", plan.name),
        String::new(),
        false,
        None,
        None,
        steps,
    );
    (registry.insert(record), true)
}

pub(crate) fn start_login_job(
    handle: JobHandle,
    home: PathBuf,
    backend: Arc<dyn OnboardingBackend>,
) {
    std::thread::spawn(move || {
        execute_login_job(&handle, &home, backend.as_ref());
    });
}

pub(crate) fn start_install_job(
    handle: JobHandle,
    provider: ProviderId,
    user_home: PathBuf,
    backend: Arc<dyn OnboardingBackend>,
) {
    std::thread::spawn(move || {
        execute_install_job(&handle, provider, &user_home, backend.as_ref());
    });
}

fn mark_subscription_profile(
    home: &Path,
    provider: ProviderId,
    profile: &str,
) -> Result<(), String> {
    crate::config::update_config_file(home, true, |file| {
        if profile != "default" {
            file.profiles
                .entry(provider.as_str().to_string())
                .or_default()
                .entry(profile.to_string())
                .or_default();
        }
        let entry = crate::config::scoped_auth_entry_mut(file, provider, profile)
            .ok_or_else(|| anyhow::anyhow!("the profile could not be created"))?;
        entry.mode = Some(crate::config::AuthMode::Subscription);
        Ok(())
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

pub(crate) fn execute_login_job(handle: &JobHandle, home: &Path, backend: &dyn OnboardingBackend) {
    let (provider, profile, cancel) = {
        let record = handle.lock().unwrap();
        (
            record.snapshot.provider,
            record
                .snapshot
                .profile
                .clone()
                .unwrap_or_else(|| "default".to_string()),
            record.cancel.clone(),
        )
    };
    let name = provider_name(provider);
    let mut on_line = |line: &str| record_line(handle, line);
    let outcome = backend.run_login(provider, home, &cancel, LOGIN_TIMEOUT, &mut on_line);
    match outcome {
        StepOutcome::Cancelled => cancel_worker(handle, "Sign-in cancelled."),
        StepOutcome::TimedOut => {
            finish_job(
                handle,
                JobState::TimedOut,
                format!("{name} did not finish signing in."),
                "Start the sign-in again and complete it in your browser.",
                None,
            );
        }
        StepOutcome::Failed(message) => {
            finish_job(
                handle,
                JobState::Failed,
                format!("{name} could not finish signing in."),
                message,
                None,
            );
        }
        StepOutcome::Exited {
            code,
            success: true,
        } => complete_login_success(handle, home, provider, &profile, name, code),
        StepOutcome::Exited {
            success: false,
            code,
        } => {
            let hint = match code {
                Some(code) => format!("The sign-in closed with code {code}. Try again."),
                None => "The sign-in did not finish. Try again.".to_string(),
            };
            finish_job(
                handle,
                JobState::Failed,
                format!("{name} did not finish signing in."),
                hint,
                code,
            );
        }
    }
}

/// Commits the profile and the terminal state under the job lock so a cancel
/// that arrives during the save cannot leave subscription mode behind.
fn complete_login_success(
    handle: &JobHandle,
    home: &Path,
    provider: ProviderId,
    profile: &str,
    name: &str,
    code: Option<i32>,
) {
    let mut record = handle.lock().unwrap();
    if record.snapshot.state != JobState::Running {
        return;
    }
    match mark_subscription_profile(home, provider, profile) {
        Ok(()) => {
            record.snapshot.state = JobState::Succeeded;
            record.snapshot.finished_at = Some(unix_now());
            record.snapshot.message = format!("Signed in to {name}.");
            record.snapshot.hint = String::new();
            record.snapshot.exit_code = code;
        }
        Err(error) => {
            record.snapshot.state = JobState::Failed;
            record.snapshot.finished_at = Some(unix_now());
            record.snapshot.message =
                "The sign-in finished, but Baton could not save the profile.".to_string();
            record.snapshot.hint = error;
            record.snapshot.exit_code = code;
        }
    }
}

struct TempWorkDir(PathBuf);

impl TempWorkDir {
    fn create() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("baton-install-{}", uuid::Uuid::new_v4()));
        crate::claim::create_private_dir(&dir)
            .map_err(|error| format!("Could not create a temporary folder: {error}"))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set_step(handle: &JobHandle, index: usize) {
    let mut record = handle.lock().unwrap();
    let last = record.snapshot.steps.len().saturating_sub(1);
    record.snapshot.step_index = index.min(last);
}

pub(crate) fn execute_install_job(
    handle: &JobHandle,
    provider: ProviderId,
    user_home: &Path,
    backend: &dyn OnboardingBackend,
) {
    let (cancel, name) = {
        let record = handle.lock().unwrap();
        (record.cancel.clone(), provider_name(provider))
    };
    let platform = backend.platform();
    let arch = backend.arch();
    let recipe = install_recipe(provider, platform, arch);
    if !recipe.supported {
        finish_job(
            handle,
            JobState::Failed,
            format!("{name} cannot be installed automatically on this computer."),
            recipe.unsupported_reason.to_string(),
            None,
        );
        return;
    }
    let work_dir = match TempWorkDir::create() {
        Ok(dir) => dir,
        Err(error) => {
            finish_job(
                handle,
                JobState::Failed,
                format!("{name} could not be installed."),
                error,
                None,
            );
            return;
        }
    };
    let actions = install_actions(provider, platform, arch, work_dir.path(), user_home);
    let verify_step = recipe.steps.len().saturating_sub(1);
    for (index, action) in actions.iter().enumerate() {
        set_step(handle, index);
        let mut on_line = |line: &str| record_line(handle, line);
        match backend.run_action(
            action,
            work_dir.path(),
            &cancel,
            INSTALL_STEP_TIMEOUT,
            &mut on_line,
        ) {
            StepOutcome::Cancelled => {
                cancel_worker(handle, "Installation cancelled.");
                return;
            }
            StepOutcome::TimedOut => {
                finish_job(
                    handle,
                    JobState::TimedOut,
                    format!("{name} took too long to install."),
                    "Try again, or install it from a terminal.",
                    None,
                );
                return;
            }
            StepOutcome::Failed(message) => {
                finish_job(
                    handle,
                    JobState::Failed,
                    format!("{name} could not be installed."),
                    message,
                    None,
                );
                return;
            }
            StepOutcome::Exited {
                code,
                success: true,
            } => {
                let _ = code;
            }
            StepOutcome::Exited {
                code,
                success: false,
            } => {
                let hint = match code {
                    Some(code) => format!("The installer closed with code {code}."),
                    None => "The installer did not finish.".to_string(),
                };
                finish_job(
                    handle,
                    JobState::Failed,
                    format!("{name} could not be installed."),
                    hint,
                    code,
                );
                return;
            }
        }
    }
    set_step(handle, verify_step);
    let Some(path) = backend.find_executable(provider.binary_name()) else {
        finish_job(
            handle,
            JobState::Failed,
            format!(
                "{name} finished installing, but Baton could not find {}.",
                provider.binary_name()
            ),
            format!("Install {name} from a terminal and try again."),
            None,
        );
        return;
    };
    let Some(version) = backend.probe_version(&path) else {
        finish_job(
            handle,
            JobState::Failed,
            format!("{name} finished installing, but Baton could not run it."),
            format!(
                "Run `{} --version` in a terminal to check the install.",
                provider.binary_name()
            ),
            None,
        );
        return;
    };
    let mut record = handle.lock().unwrap();
    if record.snapshot.state != JobState::Running {
        return;
    }
    record.snapshot.state = JobState::Succeeded;
    record.snapshot.finished_at = Some(unix_now());
    record.snapshot.installed = Some(true);
    record.snapshot.path = Some(path.to_string_lossy().to_string());
    record.snapshot.version = Some(version);
    record.snapshot.message = format!("{name} is installed.");
    record.snapshot.hint = String::new();
    record.snapshot.exit_code = Some(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn fake_handle(kind: JobKind, provider: ProviderId) -> JobHandle {
        let snapshot = JobSnapshot {
            id: "job-test".to_string(),
            kind,
            provider,
            profile: if kind == JobKind::Login {
                Some("default".to_string())
            } else {
                None
            },
            state: JobState::Running,
            started_at: 1,
            finished_at: None,
            oauth_url: None,
            device_code: None,
            message: String::new(),
            hint: String::new(),
            exit_code: None,
            lines: Vec::new(),
            steps: Vec::new(),
            step_index: 0,
            installed: None,
            path: None,
            version: None,
            output_bytes: 0,
        };
        Arc::new(Mutex::new(JobRecord {
            snapshot,
            cancel: Arc::new(AtomicBool::new(false)),
            finalized: false,
            finalizing: false,
            grant_id: "grant-test".to_string(),
            environment: "test".to_string(),
        }))
    }

    #[test]
    fn sanitize_output_line_strips_ansi_and_caps_length() {
        let raw = "\u{1b}[31mGo to https://auth.example.com/oauth\u{1b}[0m";
        assert_eq!(
            sanitize_output_line(raw),
            "Go to https://auth.example.com/oauth"
        );
        let long = "x".repeat(MAX_JOB_LINE_CHARS + 50);
        assert_eq!(
            sanitize_output_line(&long).chars().count(),
            MAX_JOB_LINE_CHARS
        );
    }

    #[test]
    fn extract_https_url_accepts_only_clean_https_urls() {
        assert_eq!(
            extract_https_url("Open https://auth.example.com/oauth?state=abc&x=1.").as_deref(),
            Some("https://auth.example.com/oauth?state=abc&x=1")
        );
        assert_eq!(
            extract_https_url("split https://auth.example.com/\u{1b}[0moauth").as_deref(),
            Some("https://auth.example.com/")
        );
        assert_eq!(
            extract_https_url("go to https://auth.example.com/device").as_deref(),
            Some("https://auth.example.com/device")
        );
        assert_eq!(extract_https_url("http://auth.example.com/oauth"), None);
        assert_eq!(extract_https_url("javascript:alert(1)"), None);
        assert_eq!(
            extract_https_url("https://user:pass@auth.example.com/oauth"),
            None
        );
        assert_eq!(extract_https_url("https://"), None);
    }

    #[test]
    fn long_oauth_urls_survive_display_truncation() {
        let handle = fake_handle(JobKind::Login, ProviderId::Codex);
        let url = format!(
            "https://auth.example.com/oauth?code_challenge={}",
            "a".repeat(900)
        );
        record_line(&handle, &format!("Open this link: {url}"));
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.oauth_url.as_deref(), Some(url.as_str()));
        assert!(snapshot.lines[0].chars().count() <= MAX_JOB_LINE_CHARS);
        cancel(&handle);
        record_line(&handle, "Go to https://auth.example.com/other");
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.oauth_url.as_deref(), Some(url.as_str()));
        assert_eq!(snapshot.message, "Sign-in cancelled.");
    }

    #[test]
    fn extract_device_code_reads_common_shapes() {
        assert_eq!(
            extract_device_code("Enter code: ABCD-EFGH").as_deref(),
            Some("ABCD-EFGH")
        );
        assert_eq!(
            extract_device_code("  WXYZ-1234  ").as_deref(),
            Some("WXYZ-1234")
        );
        assert_eq!(
            extract_device_code("Visit https://auth.example.com/device?user_code=ABCD-EFGH")
                .as_deref(),
            None,
            "a user_code inside a URL is read from the URL"
        );
        assert_eq!(
            device_code_from_url("https://auth.example.com/device?user_code=ABCD-EFGH").as_deref(),
            Some("ABCD-EFGH")
        );
        assert_eq!(extract_device_code("today is 2026-12-27"), None);
        assert_eq!(extract_device_code("model gpt-5.1"), None);
    }

    #[test]
    fn job_records_extract_urls_and_codes_without_storing_json_noise() {
        let handle = fake_handle(JobKind::Login, ProviderId::Codex);
        record_line(
            &handle,
            "\u{1b}[32mGo to https://auth.example.com/oauth?x=1\u{1b}[0m",
        );
        record_line(&handle, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        record_line(&handle, "Enter code: WXYZ-1234");
        let snapshot = super::snapshot(&handle);
        assert_eq!(
            snapshot.oauth_url.as_deref(),
            Some("https://auth.example.com/oauth?x=1")
        );
        assert_eq!(snapshot.device_code.as_deref(), Some("WXYZ-1234"));
        assert_eq!(snapshot.lines.len(), 2);
        assert!(snapshot.lines.iter().all(|line| !line.starts_with('{')));
    }

    #[test]
    fn job_lines_stay_within_the_output_caps() {
        let handle = fake_handle(JobKind::Install, ProviderId::Claude);
        for index in 0..(MAX_JOB_LINES * 4) {
            record_line(&handle, &format!("line {index} {}", "y".repeat(200)));
        }
        let snapshot = super::snapshot(&handle);
        assert!(snapshot.lines.len() <= MAX_JOB_LINES);
        assert!(snapshot.output_bytes <= MAX_JOB_OUTPUT_BYTES);
        assert!(snapshot.lines.last().unwrap().chars().count() <= MAX_JOB_LINE_CHARS);
    }

    #[test]
    fn install_job_lines_never_surface_sign_in_urls_or_codes() {
        let handle = fake_handle(JobKind::Install, ProviderId::Claude);
        record_line(&handle, "Downloading https://claude.ai/install.sh");
        record_line(&handle, "Enter code: ABCD-EFGH");
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.oauth_url, None);
        assert_eq!(snapshot.device_code, None);
        assert!(snapshot.message.is_empty());
        assert_eq!(snapshot.lines.len(), 2);
    }

    #[test]
    fn terminal_state_is_immutable_and_cancel_sticks() {
        let handle = fake_handle(JobKind::Login, ProviderId::Codex);
        let cancelled = cancel(&handle);
        assert_eq!(cancelled.state, JobState::Cancelled);
        assert!(!finish_job(
            &handle,
            JobState::Succeeded,
            "Signed in.",
            "",
            Some(0)
        ));
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Cancelled);
        assert_eq!(snapshot.oauth_url, None);
        assert!(begin_finalization(&handle).is_some());
        mark_finalized(&handle);
        assert!(begin_finalization(&handle).is_none());
    }

    #[test]
    fn only_one_caller_finalizes_a_terminal_job() {
        let handle = fake_handle(JobKind::Install, ProviderId::Codex);
        assert!(finish_job(
            &handle,
            JobState::Succeeded,
            "Installed.",
            "",
            Some(0)
        ));
        assert!(begin_finalization(&handle).is_some());
        assert!(
            begin_finalization(&handle).is_none(),
            "a concurrent poll must not write a second audit row"
        );
        abort_finalization(&handle);
        assert!(begin_finalization(&handle).is_some());
        mark_finalized(&handle);
        assert!(begin_finalization(&handle).is_none());
    }

    #[test]
    fn registry_reuses_a_running_job_and_prunes_terminal_ones() {
        let mut registry = JobRegistry::default();
        let now = unix_now();
        let mut first = new_login_record(
            "job-a".to_string(),
            ProviderId::Codex,
            "default",
            "grant-a",
            "test",
        );
        first.snapshot.started_at = now;
        let handle = registry.insert(first);
        assert_eq!(
            registry
                .running_login(ProviderId::Codex, "default")
                .unwrap()
                .lock()
                .unwrap()
                .snapshot
                .id,
            "job-a"
        );
        {
            let mut record = handle.lock().unwrap();
            record.snapshot.state = JobState::Succeeded;
            record.snapshot.finished_at = Some(now);
        }
        assert!(registry
            .running_login(ProviderId::Codex, "default")
            .is_none());
        let mut newer = new_login_record(
            "job-b".to_string(),
            ProviderId::Codex,
            "default",
            "grant-b",
            "test",
        );
        newer.snapshot.started_at = now;
        registry.insert(newer);
        assert!(registry.get("job-a").is_some());
        let mut later = new_login_record(
            "job-c".to_string(),
            ProviderId::Codex,
            "default",
            "grant-c",
            "test",
        );
        later.snapshot.started_at = now + JOB_RETENTION_SECS + 1;
        registry.insert(later);
        assert!(registry.get("job-a").is_none());
        let mut expired = new_login_record(
            "job-d".to_string(),
            ProviderId::Codex,
            "default",
            "grant-d",
            "test",
        );
        expired.snapshot.state = JobState::Succeeded;
        expired.snapshot.finished_at = Some(now - JOB_RETENTION_SECS - 1);
        registry.insert(expired);
        assert!(registry.get("job-d").is_none());
    }

    #[test]
    fn login_allowlist_names_builtin_harnesses_only() {
        for provider in [
            ProviderId::Claude,
            ProviderId::Codex,
            ProviderId::Cursor,
            ProviderId::Grok,
            ProviderId::OpenCode,
        ] {
            let argv = login_argv(provider).expect("cli sign-in");
            assert!(!argv.is_empty());
            assert!(["claude", "codex", "cursor-agent", "grok", "opencode"].contains(&argv[0]));
        }
        assert!(login_argv(ProviderId::Antigravity).is_none());
        let opencode = login_argv(ProviderId::OpenCode).unwrap();
        assert!(opencode.contains(&"--pure"));
        assert!(opencode.contains(&"openai"));
        assert!(opencode.contains(&"ChatGPT Pro/Plus (browser)"));
    }

    #[test]
    fn install_recipes_cover_macos_windows_and_linux() {
        for provider in ProviderId::all() {
            for platform in [
                InstallPlatform::MacOs,
                InstallPlatform::Windows,
                InstallPlatform::Linux,
            ] {
                let recipe = install_recipe(*provider, platform, "aarch64");
                assert!(recipe.supported, "{provider} {platform:?}");
                assert!(
                    recipe.source_url.starts_with("https://"),
                    "{provider} {platform:?}"
                );
                assert!(!recipe.steps.is_empty());
                assert!(!recipe.prerequisites.is_empty());
            }
            let other = install_recipe(*provider, InstallPlatform::Other, "x86_64");
            assert!(!other.supported);
        }
        let claude = install_recipe(ProviderId::Claude, InstallPlatform::MacOs, "aarch64");
        assert_eq!(claude.source_url, "https://claude.ai/install.sh");
        let codex = install_recipe(ProviderId::Codex, InstallPlatform::Windows, "x86_64");
        assert_eq!(codex.source_url, "https://chatgpt.com/codex/install.ps1");
        assert_eq!(codex.env, [("CODEX_NON_INTERACTIVE", "1")]);
        let opencode_x64 = install_recipe(ProviderId::OpenCode, InstallPlatform::Windows, "x86_64");
        assert!(opencode_x64.archive);
        assert!(opencode_x64
            .source_url
            .ends_with("opencode-windows-x64.zip"));
        let opencode_arm =
            install_recipe(ProviderId::OpenCode, InstallPlatform::Windows, "aarch64");
        assert!(opencode_arm
            .source_url
            .ends_with("opencode-windows-arm64.zip"));
        let opencode_unknown =
            install_recipe(ProviderId::OpenCode, InstallPlatform::Windows, "riscv64");
        assert!(!opencode_unknown.supported);
    }

    #[test]
    fn install_actions_are_static_and_platform_specific() {
        let work = Path::new("/tmp/baton-work");
        let home = Path::new("/home/someone");
        let unix = install_actions(
            ProviderId::Claude,
            InstallPlatform::Linux,
            "x86_64",
            work,
            home,
        );
        assert_eq!(
            unix[0],
            InstallAction::Fetch {
                url: "https://claude.ai/install.sh",
                dest: work.join("install.sh"),
            }
        );
        assert!(matches!(
            &unix[1],
            InstallAction::RunScript {
                shell: ScriptShell::Bash,
                ..
            }
        ));
        let windows_codex = install_actions(
            ProviderId::Codex,
            InstallPlatform::Windows,
            "x86_64",
            work,
            home,
        );
        assert!(matches!(
            &windows_codex[1],
            InstallAction::RunScript {
                shell: ScriptShell::PowerShellFile,
                env,
                ..
            } if *env == [("CODEX_NON_INTERACTIVE", "1")]
        ));
        let windows_opencode = install_actions(
            ProviderId::OpenCode,
            InstallPlatform::Windows,
            "x86_64",
            work,
            home,
        );
        assert!(matches!(
            &windows_opencode[1],
            InstallAction::ExpandZip { dest, exe_name, .. }
                if exe_name == &"opencode.exe"
                    && dest == &home.join(".opencode").join("bin").join("opencode.exe")
        ));
        let unsupported = install_actions(
            ProviderId::Claude,
            InstallPlatform::Other,
            "x86_64",
            work,
            home,
        );
        assert!(unsupported.is_empty());
    }

    struct FakeBackend {
        platform: InstallPlatform,
        arch: &'static str,
        executable: Mutex<Option<PathBuf>>,
        version: Mutex<Option<String>>,
        missing_tools: Vec<&'static str>,
        login_outcome: StepOutcome,
        login_lines: Vec<String>,
        action_outcomes: Mutex<Vec<StepOutcome>>,
        actions_seen: AtomicUsize,
    }

    impl FakeBackend {
        fn new(platform: InstallPlatform) -> Self {
            Self {
                platform,
                arch: "x86_64",
                executable: Mutex::new(None),
                version: Mutex::new(Some("1.2.3".to_string())),
                missing_tools: Vec::new(),
                login_outcome: StepOutcome::Exited {
                    code: Some(0),
                    success: true,
                },
                login_lines: Vec::new(),
                action_outcomes: Mutex::new(Vec::new()),
                actions_seen: AtomicUsize::new(0),
            }
        }
    }

    impl OnboardingBackend for FakeBackend {
        fn platform(&self) -> InstallPlatform {
            self.platform
        }

        fn arch(&self) -> &'static str {
            self.arch
        }

        fn find_executable(&self, _name: &str) -> Option<PathBuf> {
            self.executable.lock().unwrap().clone()
        }

        fn find_tool(&self, name: &str) -> Option<PathBuf> {
            if self.missing_tools.contains(&name) {
                None
            } else {
                Some(PathBuf::from(format!("/usr/bin/{name}")))
            }
        }

        fn probe_version(&self, _executable: &Path) -> Option<String> {
            self.version.lock().unwrap().clone()
        }

        fn run_login(
            &self,
            _provider: ProviderId,
            _home: &Path,
            _cancel: &AtomicBool,
            _timeout: Duration,
            on_line: &mut dyn FnMut(&str),
        ) -> StepOutcome {
            for line in &self.login_lines {
                on_line(line);
            }
            self.login_outcome.clone()
        }

        fn run_action(
            &self,
            _action: &InstallAction,
            _work_dir: &Path,
            _cancel: &AtomicBool,
            _timeout: Duration,
            on_line: &mut dyn FnMut(&str),
        ) -> StepOutcome {
            self.actions_seen.fetch_add(1, Ordering::Relaxed);
            on_line(&format!(
                "step {}",
                self.actions_seen.load(Ordering::Relaxed)
            ));
            let mut outcomes = self.action_outcomes.lock().unwrap();
            if outcomes.is_empty() {
                StepOutcome::Exited {
                    code: Some(0),
                    success: true,
                }
            } else {
                outcomes.remove(0)
            }
        }
    }

    #[test]
    fn a_successful_login_sets_subscription_mode_and_keeps_api_fields() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"mode":"api","apiSource":"third-party","api_key":"sk-old"}}"#,
        )
        .unwrap();
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::MacOs);
        backend.executable = Mutex::new(Some(PathBuf::from("/usr/local/bin/codex")));
        backend.login_lines = vec![
            "Go to https://auth.example.com/oauth?state=one".to_string(),
            "Enter code: ABCD-EFGH".to_string(),
        ];
        let (handle, start) = create_login_job(
            &mut registry,
            ProviderId::Codex,
            "default",
            "grant-a",
            "test",
            &backend,
        )
        .unwrap();
        assert!(start);
        execute_login_job(&handle, home.path(), &backend);
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Succeeded);
        assert_eq!(
            snapshot.oauth_url.as_deref(),
            Some("https://auth.example.com/oauth?state=one")
        );
        assert_eq!(snapshot.device_code.as_deref(), Some("ABCD-EFGH"));
        let file = crate::config::load_config_file(home.path()).unwrap();
        let entry = &file.providers["codex"];
        assert_eq!(entry.mode, Some(crate::config::AuthMode::Subscription));
        assert_eq!(entry.api_source.as_deref(), Some("third-party"));
        assert_eq!(entry.api_key.as_deref(), Some("sk-old"));
    }

    #[test]
    fn a_failed_login_does_not_set_subscription_mode() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::MacOs);
        backend.executable = Mutex::new(Some(PathBuf::from("/usr/local/bin/codex")));
        backend.login_outcome = StepOutcome::Exited {
            code: Some(1),
            success: false,
        };
        let (handle, _) = create_login_job(
            &mut registry,
            ProviderId::Codex,
            "default",
            "grant-a",
            "test",
            &backend,
        )
        .unwrap();
        execute_login_job(&handle, home.path(), &backend);
        assert_eq!(super::snapshot(&handle).state, JobState::Failed);
        assert!(crate::config::load_config_file(home.path()).is_none());
    }

    #[test]
    fn a_named_profile_is_created_by_a_successful_login() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::MacOs);
        backend.executable = Mutex::new(Some(PathBuf::from("/usr/local/bin/claude")));
        let (handle, _) = create_login_job(
            &mut registry,
            ProviderId::Claude,
            "work",
            "grant-a",
            "test",
            &backend,
        )
        .unwrap();
        execute_login_job(&handle, home.path(), &backend);
        assert_eq!(super::snapshot(&handle).state, JobState::Succeeded);
        let file = crate::config::load_config_file(home.path()).unwrap();
        assert_eq!(
            file.profiles["claude"]["work"].mode,
            Some(crate::config::AuthMode::Subscription)
        );
    }

    #[test]
    fn login_jobs_reuse_the_same_profile_and_conflict_across_profiles() {
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::MacOs);
        backend.executable = Mutex::new(Some(PathBuf::from("/usr/local/bin/codex")));
        let (first, start) = create_login_job(
            &mut registry,
            ProviderId::Codex,
            "default",
            "grant-a",
            "test",
            &backend,
        )
        .unwrap();
        assert!(start);
        let (again, start_again) = create_login_job(
            &mut registry,
            ProviderId::Codex,
            "default",
            "grant-b",
            "test",
            &backend,
        )
        .unwrap();
        assert!(!start_again);
        assert_eq!(super::snapshot(&first).id, super::snapshot(&again).id);
        let conflict = create_login_job(
            &mut registry,
            ProviderId::Codex,
            "work",
            "grant-c",
            "test",
            &backend,
        );
        assert!(matches!(conflict, Err(StartJobError::Conflict(_))));
    }

    #[test]
    fn login_requires_an_installed_harness() {
        let mut registry = JobRegistry::default();
        let backend = FakeBackend::new(InstallPlatform::MacOs);
        let error = create_login_job(
            &mut registry,
            ProviderId::Cursor,
            "default",
            "grant-a",
            "test",
            &backend,
        );
        assert!(
            matches!(error, Err(StartJobError::NotInstalled(message)) if message.contains("Cursor"))
        );
    }

    #[test]
    fn an_install_job_runs_each_action_and_verifies_the_binary() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::Linux);
        backend.executable = Mutex::new(None);
        let (handle, start) = create_install_job(
            &mut registry,
            ProviderId::Claude,
            "grant-a",
            "test",
            &backend,
        );
        assert!(start);
        assert_eq!(super::snapshot(&handle).state, JobState::Running);
        backend.executable = Mutex::new(Some(PathBuf::from("/home/someone/.local/bin/claude")));
        execute_install_job(&handle, ProviderId::Claude, home.path(), &backend);
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Succeeded, "{}", snapshot.hint);
        assert_eq!(snapshot.installed, Some(true));
        assert_eq!(
            snapshot.path.as_deref(),
            Some("/home/someone/.local/bin/claude")
        );
        assert_eq!(snapshot.version.as_deref(), Some("1.2.3"));
        assert_eq!(snapshot.step_index, 2);
        assert_eq!(snapshot.lines, vec!["step 1", "step 2"]);
    }

    #[test]
    fn an_install_fails_when_verification_cannot_find_the_binary() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = JobRegistry::default();
        let backend = FakeBackend::new(InstallPlatform::Linux);
        let (handle, _) = create_install_job(
            &mut registry,
            ProviderId::Claude,
            "grant-a",
            "test",
            &backend,
        );
        execute_install_job(&handle, ProviderId::Claude, home.path(), &backend);
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Failed);
        assert_eq!(snapshot.installed, Some(false));
        assert!(
            snapshot.message.contains("could not find claude"),
            "{}",
            snapshot.message
        );
        assert_eq!(backend.actions_seen.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn an_install_fails_when_the_installer_exits_nonzero() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = JobRegistry::default();
        let backend = FakeBackend::new(InstallPlatform::Linux);
        *backend.action_outcomes.lock().unwrap() = vec![
            StepOutcome::Exited {
                code: Some(0),
                success: true,
            },
            StepOutcome::Exited {
                code: Some(7),
                success: false,
            },
        ];
        let (handle, _) = create_install_job(
            &mut registry,
            ProviderId::Claude,
            "grant-a",
            "test",
            &backend,
        );
        execute_install_job(&handle, ProviderId::Claude, home.path(), &backend);
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Failed);
        assert_eq!(snapshot.exit_code, Some(7));
        assert!(snapshot.hint.contains("code 7"), "{}", snapshot.hint);
    }

    #[test]
    fn an_install_with_a_missing_prerequisite_fails_fast() {
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::MacOs);
        backend.missing_tools = vec!["curl"];
        let (handle, start) = create_install_job(
            &mut registry,
            ProviderId::Claude,
            "grant-a",
            "test",
            &backend,
        );
        assert!(!start);
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Failed);
        assert!(
            snapshot.message.contains("needs curl"),
            "{}",
            snapshot.message
        );
        assert_eq!(backend.actions_seen.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn an_already_installed_harness_returns_without_running_actions() {
        let mut registry = JobRegistry::default();
        let mut backend = FakeBackend::new(InstallPlatform::Windows);
        backend.executable = Mutex::new(Some(PathBuf::from("C:/Users/t/claude.exe")));
        let (handle, start) = create_install_job(
            &mut registry,
            ProviderId::Claude,
            "grant-a",
            "test",
            &backend,
        );
        assert!(!start);
        let snapshot = super::snapshot(&handle);
        assert_eq!(snapshot.state, JobState::Succeeded);
        assert_eq!(snapshot.installed, Some(true));
        assert_eq!(snapshot.version.as_deref(), Some("1.2.3"));
        assert!(snapshot.message.contains("already installed"));
    }

    #[test]
    fn an_install_cancel_keeps_the_cancelled_state() {
        let home = tempfile::tempdir().unwrap();
        let mut registry = JobRegistry::default();
        let backend = FakeBackend::new(InstallPlatform::Linux);
        let (handle, _) = create_install_job(
            &mut registry,
            ProviderId::Claude,
            "grant-a",
            "test",
            &backend,
        );
        *backend.action_outcomes.lock().unwrap() = vec![StepOutcome::Cancelled];
        *backend.executable.lock().unwrap() =
            Some(PathBuf::from("/home/someone/.local/bin/claude"));
        execute_install_job(&handle, ProviderId::Claude, home.path(), &backend);
        assert_eq!(super::snapshot(&handle).state, JobState::Cancelled);
    }

    #[test]
    fn plan_json_reports_installed_state_and_missing_tools() {
        let mut backend = FakeBackend::new(InstallPlatform::Windows);
        backend.executable = Mutex::new(None);
        backend.missing_tools = vec!["powershell"];
        let plan = plan_json(ProviderId::Codex, &backend);
        assert_eq!(plan["provider"], "codex");
        assert_eq!(plan["os"], "windows");
        assert_eq!(plan["installed"], false);
        assert_eq!(plan["supported"], true);
        assert_eq!(plan["missing_prerequisites"], json!(["powershell"]));
        assert_eq!(plan["prerequisites"][0]["present"], false);
        assert_eq!(plan["source_url"], "https://chatgpt.com/codex/install.ps1");
        backend.missing_tools.clear();
        backend.executable = Mutex::new(Some(PathBuf::from("C:/codex.exe")));
        let installed = plan_json(ProviderId::Codex, &backend);
        assert_eq!(installed["installed"], true);
        assert_eq!(installed["version"], "1.2.3");
    }

    #[test]
    fn an_unverified_binary_is_not_reported_as_installed() {
        let mut backend = FakeBackend::new(InstallPlatform::Linux);
        backend.executable =
            Mutex::new(Some(PathBuf::from("/home/someone/.local/bin/claude")));
        *backend.version.lock().unwrap() = None;
        let plan = plan_json(ProviderId::Claude, &backend);
        assert_eq!(plan["installed"], false);
        assert_eq!(plan["path"], "/home/someone/.local/bin/claude");
        assert_eq!(plan["version"], Value::Null);
    }
}
