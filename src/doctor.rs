//! Read-only environment and provider readiness report for humans and agents.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::{get_default_provider, load_config_file, resolve_config};
use crate::process::probe;
use crate::store::BatonStore;
use crate::types::ProviderId;

pub const SCHEMA_VERSION: u32 = 1;

/// How a harness CLI was installed, and which manager updates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateManager {
    Homebrew,
    Npm,
    Pnpm,
    Yarn,
    Bun,
    SelfUpdate,
    Unknown,
}

impl UpdateManager {
    pub fn as_str(self) -> &'static str {
        match self {
            UpdateManager::Homebrew => "homebrew",
            UpdateManager::Npm => "npm",
            UpdateManager::Pnpm => "pnpm",
            UpdateManager::Yarn => "yarn",
            UpdateManager::Bun => "bun",
            UpdateManager::SelfUpdate => "self-update",
            UpdateManager::Unknown => "unknown",
        }
    }
}

/// What the installed harness reports about itself, and how to update it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessUpdate {
    /// The version the installed binary reported, when it answered.
    pub version: Option<String>,
    pub manager: UpdateManager,
    /// The formula or package name the manager needs.
    pub package: Option<String>,
    /// The exact argv that updates the harness.
    pub command: Option<Vec<String>>,
    /// Why no update command is known.
    pub note: Option<String>,
    /// The newest release the install channel reports, when it was checked.
    pub latest: Option<String>,
    /// Why the newest release could not be read, when it was checked.
    pub latest_note: Option<String>,
}

impl HarnessUpdate {
    fn missing() -> HarnessUpdate {
        HarnessUpdate {
            version: None,
            manager: UpdateManager::Unknown,
            package: None,
            command: None,
            note: Some("not installed".to_string()),
            latest: None,
            latest_note: None,
        }
    }

    /// The command as a reader types it, quoting parts that contain spaces.
    pub fn command_line(&self) -> Option<String> {
        self.command.as_ref().map(|argv| {
            argv.iter()
                .map(|part| {
                    if part.contains(char::is_whitespace) {
                        format!("\"{part}\"")
                    } else {
                        part.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
    }
}

#[derive(Debug, Clone)]
pub struct ProviderCheck {
    pub provider: ProviderId,
    pub executable: Option<PathBuf>,
    pub model: String,
    /// The named profile that supplied the auth entry, if any.
    pub profile: Option<String>,
    pub auth_mode: String,
    pub permission_mode: String,
    pub config_file: Option<PathBuf>,
    /// The installed version and the command that updates it.
    pub update: HarnessUpdate,
}

/// A configured agent as doctor reports it.
#[derive(Debug, Clone)]
pub struct ConfiguredAgentCheck {
    pub name: String,
    pub command: String,
    pub executable: Option<PathBuf>,
    pub model: Option<String>,
}

impl ConfiguredAgentCheck {
    pub fn installed(&self) -> bool {
        self.executable.is_some()
    }
}

impl ProviderCheck {
    pub fn installed(&self) -> bool {
        self.executable.is_some()
    }

    fn config_state(&self) -> &'static str {
        match self.config_file.as_ref() {
            Some(path) if path.is_file() => "config present",
            Some(_) => "config missing",
            None => "config n/a",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessCheck {
    pub pid: u32,
    pub provider: ProviderId,
    pub port: Option<u16>,
    pub process_alive: bool,
    pub owner_running: bool,
    pub command_matches: bool,
    pub start_matches: bool,
}

#[derive(Debug, Clone)]
pub struct InstallationCheck {
    /// The binary running this report.
    pub executable: Option<PathBuf>,
    /// The `baton` that PATH resolves to.
    pub on_path: Option<PathBuf>,
}

impl InstallationCheck {
    pub fn shadowed(&self) -> bool {
        match (&self.executable, &self.on_path) {
            (Some(current), Some(on_path)) => !same_file(current, on_path),
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DoctorReport {
    pub install: InstallationCheck,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub db_path: PathBuf,
    pub db_bytes: u64,
    pub thread_count: usize,
    pub config_file: PathBuf,
    pub config_exists: bool,
    pub default_provider: Option<ProviderId>,
    pub providers: Vec<ProviderCheck>,
    /// Agents the user configured by name, with the command each one runs.
    pub configured_agents: Vec<ConfiguredAgentCheck>,
    pub processes: Vec<ProcessCheck>,
    pub agent_usage: Vec<crate::resources::AgentUsage>,
    pub resources: crate::resources::HostResources,
    pub pressure: crate::resources::PressureState,
    pub warnings: Vec<String>,
}

/// The store fields doctor reads, captured under the caller's lock so a
/// version probe never runs while the store is held.
pub struct StoreSnapshot {
    pub thread_count: usize,
    pub processes: Vec<crate::store::ProviderProcessRow>,
}

pub fn snapshot(store: &BatonStore) -> Result<StoreSnapshot> {
    Ok(StoreSnapshot {
        thread_count: store.list_threads(None)?.len(),
        processes: store.list_provider_processes()?,
    })
}

pub fn build(home: &Path, cwd: &Path, store: &BatonStore) -> Result<DoctorReport> {
    let snapshot = snapshot(store)?;
    build_from_snapshot(home, cwd, &snapshot)
}

pub fn build_from_snapshot(
    home: &Path,
    cwd: &Path,
    snapshot: &StoreSnapshot,
) -> Result<DoctorReport> {
    build_with_installation(
        home,
        cwd,
        snapshot,
        find_executable,
        std::env::current_exe().ok(),
        find_executable("baton"),
    )
}

#[cfg(test)]
fn build_with_lookup(
    home: &Path,
    cwd: &Path,
    store: &BatonStore,
    lookup: impl Fn(&str) -> Option<PathBuf>,
) -> Result<DoctorReport> {
    let snapshot = snapshot(store)?;
    build_with_installation(home, cwd, &snapshot, lookup, None, None)
}

fn build_with_installation(
    home: &Path,
    cwd: &Path,
    snapshot: &StoreSnapshot,
    lookup: impl Fn(&str) -> Option<PathBuf>,
    install_executable: Option<PathBuf>,
    install_on_path: Option<PathBuf>,
) -> Result<DoctorReport> {
    let config = resolve_config(home, cwd);
    let mut warnings_from_config: Option<String> = None;
    let mut providers = Vec::new();
    for provider in ProviderId::all() {
        let effective = config.for_provider(*provider);
        providers.push(ProviderCheck {
            provider: *provider,
            executable: lookup(provider_executable(*provider)),
            model: effective.model.clone(),
            profile: effective.profile.clone(),
            auth_mode: effective.mode.as_str().to_string(),
            permission_mode: effective.permission_mode.as_str().to_string(),
            config_file: provider_config_file(*provider),
            update: HarnessUpdate::missing(),
        });
    }
    fill_updates(&mut providers);

    let db_path = home.join("baton.sqlite");
    let db_bytes = std::fs::metadata(&db_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let thread_count = snapshot.thread_count;
    let config_file = home.join("config.json");
    let config_exists = config_file.is_file();
    let default_provider = get_default_provider(home);
    let processes = snapshot
        .processes
        .iter()
        .map(|row| {
            let state = probe(row);
            ProcessCheck {
                pid: row.pid,
                provider: row.provider,
                port: row.port,
                process_alive: state.alive,
                owner_running: state.owner_running,
                command_matches: state.command_matches,
                start_matches: state.start_matches,
            }
        })
        .collect::<Vec<_>>();

    let configured_agents = match crate::config::configured_agents(home) {
        Ok(agents) => agents
            .into_values()
            .map(|agent| ConfiguredAgentCheck {
                executable: lookup(&agent.command),
                name: agent.key.to_string(),
                command: agent.command,
                model: agent.model,
            })
            .collect::<Vec<_>>(),
        Err(error) => {
            warnings_from_config = Some(format!("configured agents are unusable: {error}"));
            Vec::new()
        }
    };
    let agent_usage = crate::resources::rank_agents(
        &processes
            .iter()
            .filter(|process| process.process_alive)
            .map(|process| (process.provider.as_str().to_string(), process.pid))
            .collect::<Vec<_>>(),
    );
    let resources = crate::resources::HostResources::sample(home);
    let pressure = crate::resources::observe_pressure(home, &resources, &crate::store::now_iso());
    let install = InstallationCheck {
        executable: install_executable,
        on_path: install_on_path,
    };
    let mut warnings = Vec::new();
    if let Some(warning) = warnings_from_config {
        warnings.push(warning);
    }
    if install.shadowed() {
        warnings.push(format!(
            "baton on PATH is {} but this binary is {}; run {} --version and put the intended install earlier in PATH",
            install.on_path.as_ref().unwrap().display(),
            install.executable.as_ref().unwrap().display(),
            install.on_path.as_ref().unwrap().display()
        ));
    }
    for agent in &configured_agents {
        if !agent.installed() {
            warnings.push(format!(
                "configured agent {}: command `{}` not found on PATH",
                agent.name, agent.command
            ));
        }
    }
    if config_exists && load_config_file(home).is_none() {
        warnings.push(format!(
            "baton config {} exists but could not be parsed",
            config_file.display()
        ));
    }
    if let Some(provider) = default_provider {
        if let Some(check) = providers.iter().find(|check| check.provider == provider) {
            if !check.installed() {
                warnings.push(format!(
                    "default provider {provider} executable `{}` not found on PATH",
                    provider_executable(provider)
                ));
            }
        }
    }
    for process in &processes {
        if !process.process_alive {
            warnings.push(format!(
                "tracked {} process {} is not alive",
                process.provider, process.pid
            ));
        } else if !process.command_matches || !process.start_matches {
            warnings.push(format!(
                "tracked {} process {} failed its recorded identity check (command or start time changed, or no start recorded)",
                process.provider, process.pid
            ));
        }
    }

    Ok(DoctorReport {
        install,
        home: home.to_path_buf(),
        cwd: cwd.to_path_buf(),
        db_path,
        db_bytes,
        thread_count,
        config_file,
        config_exists,
        default_provider,
        providers,
        configured_agents,
        processes,
        agent_usage,
        resources,
        pressure,
        warnings,
    })
}

/// How long one `--version` probe may run.
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long one harness update may run before it is stopped.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_UPDATE_OUTPUT_BYTES: usize = 8 * 1024;
const MAX_UPDATE_OUTPUT_LINES: usize = 40;

/// Probes every installed harness in parallel and records what it reports.
/// The caller has already captured the store, so no probe runs under the
/// store lock.
fn fill_updates(providers: &mut [ProviderCheck]) {
    let inputs = providers
        .iter()
        .enumerate()
        .filter_map(|(index, check)| {
            let executable = check.executable.as_ref()?;
            executable
                .is_file()
                .then(|| (index, check.provider, executable.clone()))
        })
        .collect::<Vec<_>>();
    let updates = std::thread::scope(|scope| {
        let handles = inputs
            .into_iter()
            .map(|(index, provider, executable)| {
                scope.spawn(move || (index, detect_harness_update(provider, &executable)))
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect::<Vec<_>>()
    });
    for (index, update) in updates {
        providers[index].update = update;
    }
}

/// Reads the installed version and the update path from the binary itself.
/// The install location decides the manager: a Cellar path belongs to
/// Homebrew, a `node_modules` path to its Node package manager, and a known
/// standalone CLI updates itself.
pub fn detect_harness_update(provider: ProviderId, executable: &Path) -> HarnessUpdate {
    let resolved = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let version = probe_version(executable);
    if let Some(formula) = cellar_formula(&resolved) {
        return HarnessUpdate {
            version,
            manager: UpdateManager::Homebrew,
            package: Some(formula.clone()),
            command: Some(vec!["brew".into(), "upgrade".into(), formula]),
            note: None,
            latest: None,
            latest_note: None,
        };
    }
    if let Some(package) = node_package(&resolved) {
        let manager = node_manager(&resolved);
        let latest = format!("{package}@latest");
        let command = match manager {
            UpdateManager::Pnpm => vec!["pnpm".to_string(), "add".into(), "-g".into(), latest],
            UpdateManager::Yarn => {
                vec!["yarn".to_string(), "global".into(), "add".into(), latest]
            }
            UpdateManager::Bun => vec!["bun".to_string(), "add".into(), "-g".into(), latest],
            _ => vec!["npm".to_string(), "install".into(), "-g".into(), latest],
        };
        return HarnessUpdate {
            version,
            manager,
            package: Some(package),
            command: Some(command),
            note: None,
            latest: None,
            latest_note: None,
        };
    }
    if self_updates(provider) {
        return HarnessUpdate {
            version,
            manager: UpdateManager::SelfUpdate,
            package: None,
            command: Some(vec![executable.display().to_string(), "update".into()]),
            note: None,
            latest: None,
            latest_note: None,
        };
    }
    HarnessUpdate {
        version,
        manager: UpdateManager::Unknown,
        package: None,
        command: None,
        note: Some("no known package manager; use the vendor installer".to_string()),
        latest: None,
        latest_note: None,
    }
}

fn self_updates(provider: ProviderId) -> bool {
    matches!(provider, ProviderId::Claude | ProviderId::Codex)
}

/// How long a registry or formula query may take before the check gives up.
const LATEST_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Reads the newest release the install channel names. The update manager
/// still runs its own command; this only decides whether an update is known
/// to be available, and never changes the installed harness.
fn probe_latest(update: &HarnessUpdate) -> (Option<String>, Option<String>) {
    let Some(package) = update.package.as_deref() else {
        let note = match update.manager {
            UpdateManager::SelfUpdate => {
                "the vendor CLI has no release query; run its update command".to_string()
            }
            _ => "no package name to check".to_string(),
        };
        return (None, Some(note));
    };
    match update.manager {
        UpdateManager::Homebrew => {
            match run_latest_command("brew", &["info", "--json=v2", package]) {
                Ok(output) => match brew_stable(&output) {
                    Some(version) => (Some(version), None),
                    None => (None, Some("brew info named no stable version".to_string())),
                },
                Err(note) => (None, Some(note)),
            }
        }
        UpdateManager::Npm | UpdateManager::Pnpm | UpdateManager::Yarn | UpdateManager::Bun => {
            match run_latest_command("npm", &["view", package, "version"]) {
                Ok(output) => match parse_version_line(&output) {
                    Some(version) => (Some(version), None),
                    None => (None, Some("npm view returned no version".to_string())),
                },
                Err(note) => (None, Some(note)),
            }
        }
        UpdateManager::SelfUpdate | UpdateManager::Unknown => {
            (None, Some("no release query for this channel".to_string()))
        }
    }
}

fn run_latest_command(program: &str, args: &[&str]) -> std::result::Result<String, String> {
    let mut command = std::process::Command::new(program);
    command.args(args).stdin(std::process::Stdio::null());
    crate::windows_path::bound_windows_child_path_std(&mut command);
    match crate::git_workflow::run_command_with_timeout(
        command,
        "latest release",
        LATEST_PROBE_TIMEOUT,
    ) {
        Ok(output) if output.status.success() => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(output) => Err(format!("{program} exited with {}", output.status)),
        Err(error) => Err(format!("cannot run {program}: {error}")),
    }
}

/// The stable version inside `brew info --json=v2` output.
fn brew_stable(output: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    value
        .pointer("/formulae/0/versions/stable")
        .and_then(serde_json::Value::as_str)
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
}

/// Fills `latest` and `latest_note` for every installed harness in parallel.
/// Build the report from a store snapshot before calling this, so no registry
/// probe runs under the store lock.
pub fn fill_latest(report: &mut DoctorReport) {
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = report
            .providers
            .iter()
            .map(|check| {
                let update = &check.update;
                scope.spawn(move || probe_latest(update))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| (None, Some("the latest probe panicked".to_string())))
            })
            .collect::<Vec<_>>()
    });
    for (check, (latest, note)) in report.providers.iter_mut().zip(results) {
        check.update.latest = latest;
        check.update.latest_note = note;
    }
}

/// Whether an installed version matches the channel's newest release. A
/// leading `v` is ignored; any other difference counts as an update.
fn version_matches(installed: &str, latest: &str) -> bool {
    let normalize = |version: &str| version.trim().trim_start_matches('v').to_string();
    !installed.trim().is_empty() && normalize(installed) == normalize(latest)
}

/// The latest line for a report row, when a check ran.
fn latest_line(update: &HarnessUpdate) -> Option<String> {
    if let Some(latest) = update.latest.as_deref() {
        let state = if version_matches(update.version.as_deref().unwrap_or(""), latest) {
            "up to date"
        } else {
            "update available"
        };
        return Some(format!("latest: {latest} ({state})"));
    }
    update
        .latest_note
        .as_deref()
        .map(|note| format!("latest: unknown ({note})"))
}

pub(crate) fn probe_version(executable: &Path) -> Option<String> {
    probe_version_with_timeout(executable, VERSION_PROBE_TIMEOUT)
}

pub(crate) fn probe_version_with_timeout(executable: &Path, timeout: Duration) -> Option<String> {
    let mut command = std::process::Command::new(executable);
    command.arg("--version").stdin(std::process::Stdio::null());
    crate::windows_path::bound_windows_child_path_std(&mut command);
    let output =
        crate::git_workflow::run_command_with_timeout(command, "harness --version", timeout)
            .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&output.stderr).into_owned();
    }
    parse_version_line(&text)
}

/// Takes the first token that looks like a dotted version, or the first line
/// when the output carries no version token.
fn parse_version_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.chars().take(120).collect::<String>();
    for token in line.split_whitespace() {
        let token = token.trim_matches(|ch: char| matches!(ch, '(' | ')' | ',' | ':' | ';'));
        let bare = token.strip_prefix('v').unwrap_or(token);
        if looks_like_version(bare) {
            return Some(bare.chars().take(64).collect());
        }
    }
    Some(line)
}

fn looks_like_version(value: &str) -> bool {
    let mut parts = value.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || !first.chars().all(|ch| ch.is_ascii_digit()) {
        return false;
    }
    let mut count = 1;
    for part in parts {
        if !part.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

fn cellar_formula(path: &Path) -> Option<String> {
    let parts = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>();
    let index = parts.iter().position(|part| part == "Cellar")?;
    let formula = parts.get(index + 1)?;
    (!formula.is_empty()).then(|| formula.clone())
}

/// The package name from the nearest `package.json` inside a `node_modules`
/// tree, scoped packages included.
fn node_package(executable: &Path) -> Option<String> {
    let parts = executable
        .components()
        .map(|part| part.as_os_str().to_os_string())
        .collect::<Vec<_>>();
    let index = parts
        .iter()
        .rposition(|part| part == std::ffi::OsStr::new("node_modules"))?;
    let first = parts.get(index + 1)?;
    let end = if first.to_string_lossy().starts_with('@') {
        index + 2
    } else {
        index + 1
    };
    if end >= parts.len() {
        return None;
    }
    let mut package_dir = PathBuf::new();
    for part in &parts[..=end] {
        package_dir.push(part);
    }
    package_name(&package_dir)
}

fn package_name(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    if text.len() > 256 * 1024 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = value.get("name")?.as_str()?.trim();
    if name.is_empty()
        || name.len() > 128
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '@' | '/' | '-' | '_' | '.'))
    {
        return None;
    }
    Some(name.to_string())
}

fn node_manager(path: &Path) -> UpdateManager {
    let text = path.to_string_lossy();
    if text.contains("/.pnpm/") || text.contains("/pnpm/global/") {
        UpdateManager::Pnpm
    } else if text.contains("/.bun/install/global/") || text.contains("/bun/install/global/") {
        UpdateManager::Bun
    } else if text.contains("/yarn/global/") {
        UpdateManager::Yarn
    } else {
        UpdateManager::Npm
    }
}

/// What one update run did, for the TUI to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRunReport {
    pub provider: ProviderId,
    /// The command as a reader types it.
    pub command: String,
    pub status: Option<i32>,
    pub success: bool,
    /// The bounded, sanitized output tail.
    pub output: String,
    /// The version the binary reports after the run, when it answers.
    pub version: Option<String>,
}

impl UpdateRunReport {
    /// One line a notice or report header can use.
    pub fn summary(&self) -> String {
        let outcome = if self.success {
            "updated"
        } else {
            match self.status {
                Some(code) => return format!("update failed for {} (exit {code})", self.provider),
                None => return format!("update failed for {} (no exit code)", self.provider),
            }
        };
        match &self.version {
            Some(version) => format!("{outcome} {} to {version}", self.provider),
            None => format!("{outcome} {}", self.provider),
        }
    }
}

/// Runs the exact argv the report shows. The program is executed directly,
/// never through a shell, so a package name cannot inject syntax.
pub fn run_harness_update(
    provider: ProviderId,
    executable: &Path,
    update: &HarnessUpdate,
    cwd: &Path,
) -> Result<UpdateRunReport> {
    let argv = update.command.as_ref().with_context(|| {
        format!(
            "{provider} has no update command: {}",
            update
                .note
                .as_deref()
                .unwrap_or("the install location is unclassified")
        )
    })?;
    let (program, args) = argv.split_first().context("the update command is empty")?;
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    crate::windows_path::bound_windows_child_path_std(&mut command);
    let output = crate::git_workflow::run_command_with_timeout_cancel(
        command,
        "harness update",
        UPDATE_TIMEOUT,
        None,
    )?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    let text = crate::sanitize::sanitize_terminal_text(&text).into_owned();
    Ok(UpdateRunReport {
        provider,
        command: update.command_line().unwrap_or_default(),
        status: output.status.code(),
        success: output.status.success(),
        output: bounded_tail(&text, MAX_UPDATE_OUTPUT_BYTES, MAX_UPDATE_OUTPUT_LINES),
        version: probe_version(executable),
    })
}

fn bounded_tail(text: &str, max_bytes: usize, max_lines: usize) -> String {
    let lines = text.lines().collect::<Vec<_>>();
    let start = lines.len().saturating_sub(max_lines);
    let mut tail = lines[start..].join("\n");
    if tail.len() > max_bytes {
        let mut cut = tail.len() - max_bytes;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail = tail[cut..].to_string();
    }
    tail.trim_end().to_string()
}

/// One plain-language answer to "what should I do next?" for setup.
pub fn next_action(report: &DoctorReport) -> String {
    let ready = report
        .providers
        .iter()
        .filter(|provider| provider.installed())
        .collect::<Vec<_>>();
    if ready.is_empty() {
        return "install at least one harness, then run `baton doctor` again".to_string();
    }
    if let Some(default) = report.default_provider {
        if let Some(provider) = report
            .providers
            .iter()
            .find(|provider| provider.provider == default)
        {
            if !provider.installed() {
                let suggestion = ready[0].provider;
                return format!(
                    "default provider {default} is missing; set it to {suggestion} with `baton default {suggestion}`"
                );
            }
        }
    }
    if report
        .processes
        .iter()
        .any(|process| !process.process_alive || !process.owner_running)
    {
        return "run `baton ps` to inspect stale provider processes".to_string();
    }
    "ready; start with `baton` or `baton exec`".to_string()
}

pub fn render(report: &DoctorReport) -> String {
    let mut lines = vec![
        "baton doctor".to_string(),
        format!("now: {}", next_action(report)),
    ];
    lines.push("updates:".to_string());
    for provider in &report.providers {
        lines.push(format!(
            "  {}: {}",
            provider.provider,
            describe_update(provider)
        ));
    }
    lines.extend([
        format!("home: {}", report.home.display()),
        format!("cwd: {}", report.cwd.display()),
        format!(
            "db: {} ({} bytes, {} thread(s))",
            report.db_path.display(),
            report.db_bytes,
            report.thread_count
        ),
        format!(
            "config: {} ({})",
            report.config_file.display(),
            if report.config_exists {
                "present"
            } else {
                "missing"
            }
        ),
        format!(
            "default provider: {}",
            report
                .default_provider
                .map(|provider| provider.to_string())
                .unwrap_or_else(|| "none".to_string())
        ),
        format!(
            "binary: {}",
            report
                .install
                .executable
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "unknown".to_string())
        ),
        format!(
            "binary on PATH: {} ({})",
            report
                .install
                .on_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".to_string()),
            if report.install.shadowed() {
                "shadowed"
            } else {
                "current"
            }
        ),
    ]);
    let ready = report
        .providers
        .iter()
        .filter(|provider| provider.installed())
        .map(|provider| provider.provider.to_string())
        .collect::<Vec<_>>();
    let missing = report
        .providers
        .iter()
        .filter(|provider| !provider.installed())
        .map(|provider| provider.provider.to_string())
        .collect::<Vec<_>>();
    lines.push(if ready.is_empty() {
        "ready: none; install a harness and run baton doctor again".to_string()
    } else {
        format!("ready: {}", ready.join(", "))
    });
    if !missing.is_empty() {
        lines.push(format!("missing: {}", missing.join(", ")));
    }
    lines.push("providers:".to_string());
    for provider in &report.providers {
        let status = provider
            .executable
            .as_ref()
            .map(|path| format!("ready ({})", path.display()))
            .unwrap_or_else(|| "missing".to_string());
        lines.push(format!(
            "  {}: {} | model={} | profile={} | auth={} | mode={} | {}",
            provider.provider,
            status,
            provider.model,
            provider.profile.as_deref().unwrap_or("default"),
            provider.auth_mode,
            provider.permission_mode,
            provider.config_state()
        ));
    }
    if !report.configured_agents.is_empty() {
        lines.push(format!(
            "configured agents: {}",
            report.configured_agents.len()
        ));
        for agent in &report.configured_agents {
            let status = agent
                .executable
                .as_ref()
                .map(|path| format!("ready ({})", path.display()))
                .unwrap_or_else(|| "missing".to_string());
            lines.push(format!(
                "  {}: {} | command={} | model={}",
                agent.name,
                status,
                agent.command,
                agent.model.as_deref().unwrap_or("default")
            ));
        }
    }
    if report.processes.is_empty() {
        lines.push("processes: none tracked".to_string());
    } else {
        lines.push(format!("processes: {} tracked", report.processes.len()));
        for process in &report.processes {
            lines.push(format!(
                "  {} pid={} port={} alive={} owner={} command={} start={}",
                process.provider,
                process.pid,
                process
                    .port
                    .map(|port| port.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                process.process_alive,
                process.owner_running,
                process.command_matches,
                process.start_matches
            ));
        }
    }
    if !report.agent_usage.is_empty() {
        lines.push(format!(
            "agents: {}",
            crate::resources::describe_agents(&report.agent_usage)
        ));
    }
    lines.push(format!(
        "resources: {}",
        crate::resources::describe_with_pressure(
            &report.resources,
            &report.pressure,
            chrono::Utc::now().timestamp_millis()
        )
    ));
    if report.warnings.is_empty() {
        lines.push("warnings: none".to_string());
    } else {
        lines.push("warnings:".to_string());
        for warning in &report.warnings {
            lines.push(format!("  - {warning}"));
        }
    }
    lines.join("\n")
}

/// One harness's update row: version, install manager, and the command.
fn describe_update(provider: &ProviderCheck) -> String {
    if !provider.installed() {
        return "missing".to_string();
    }
    let update = &provider.update;
    let version = update.version.as_deref().unwrap_or("unknown");
    let base = match update.command_line() {
        Some(command) => format!(
            "version={version} | {} | {command}",
            update.manager.as_str()
        ),
        None => format!(
            "version={version} | {} | {}",
            update.manager.as_str(),
            update.note.as_deref().unwrap_or("no update command known")
        ),
    };
    match update.latest.as_deref() {
        Some(latest) if version_matches(version, latest) => {
            format!("{base} | up to date ({latest})")
        }
        Some(latest) => format!("{base} | update available: {latest}"),
        None => base,
    }
}

/// A focused report for one harness, used by `/doctor <provider>`.
pub fn render_provider(report: &DoctorReport, provider: ProviderId) -> String {
    let Some(check) = report
        .providers
        .iter()
        .find(|check| check.provider == provider)
    else {
        return format!("baton doctor | {provider}\n{provider} is not configured");
    };
    let mut lines = vec![format!("baton doctor | {provider}")];
    lines.push(match &check.executable {
        Some(path) => format!("executable: {}", path.display()),
        None => "executable: missing; install the CLI, then run /doctor again".to_string(),
    });
    lines.push(format!(
        "version: {}",
        check.update.version.as_deref().unwrap_or("unknown")
    ));
    lines.push(format!("install: {}", check.update.manager.as_str()));
    if let Some(package) = &check.update.package {
        lines.push(format!("package: {package}"));
    }
    match check.update.command_line() {
        Some(command) => lines.push(format!("update: {command}")),
        None => lines.push(format!(
            "update: {}",
            check
                .update
                .note
                .as_deref()
                .unwrap_or("no update command known")
        )),
    }
    if let Some(latest) = latest_line(&check.update) {
        lines.push(latest);
    }
    lines.push(format!("model: {}", check.model));
    lines.push(format!(
        "profile: {}",
        check.profile.as_deref().unwrap_or("default")
    ));
    lines.push(format!(
        "auth: {} | mode: {}",
        check.auth_mode, check.permission_mode
    ));
    lines.push(format!(
        "config: {} ({})",
        check
            .config_file
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "n/a".to_string()),
        check.config_state()
    ));
    lines.join("\n")
}

pub fn to_json(report: &DoctorReport) -> serde_json::Value {
    let providers = report
        .providers
        .iter()
        .map(|provider| {
            serde_json::json!({
                "provider": provider.provider.as_str(),
                "installed": provider.installed(),
                "executable": provider.executable.as_ref().map(|path| path.display().to_string()),
                "model": provider.model,
                "profile": provider.profile,
                "auth_mode": provider.auth_mode,
                "permission_mode": provider.permission_mode,
                "config_file": provider.config_file.as_ref().map(|path| path.display().to_string()),
                "config_exists": provider.config_file.as_ref().map(|path| path.is_file()).unwrap_or(false),
                "update": {
                    "version": provider.update.version,
                    "manager": provider.update.manager.as_str(),
                    "package": provider.update.package,
                    "command": provider.update.command,
                    "command_line": provider.update.command_line(),
                    "note": provider.update.note,
                    "latest": provider.update.latest,
                    "latest_note": provider.update.latest_note,
                },
            })
        })
        .collect::<Vec<_>>();
    let configured_agents = report
        .configured_agents
        .iter()
        .map(|agent| {
            serde_json::json!({
                "name": agent.name,
                "command": agent.command,
                "executable": agent.executable.as_ref().map(|path| path.display().to_string()),
                "installed": agent.installed(),
                "model": agent.model,
            })
        })
        .collect::<Vec<_>>();
    let processes = report
        .processes
        .iter()
        .map(|process| {
            serde_json::json!({
                "pid": process.pid,
                "provider": process.provider.as_str(),
                "port": process.port,
                "process_alive": process.process_alive,
                "owner_running": process.owner_running,
                "command_matches": process.command_matches,
                "start_matches": process.start_matches,
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "configured_agents": configured_agents,
        "home": report.home.display().to_string(),
        "cwd": report.cwd.display().to_string(),
        "db": {
            "path": report.db_path.display().to_string(),
            "bytes": report.db_bytes,
            "thread_count": report.thread_count,
        },
        "config": {
            "path": report.config_file.display().to_string(),
            "exists": report.config_exists,
            "default_provider": report.default_provider.map(|provider| provider.as_str()),
        },
        "install": {
            "executable": report.install.executable.as_ref().map(|path| path.display().to_string()),
            "on_path": report.install.on_path.as_ref().map(|path| path.display().to_string()),
            "shadowed": report.install.shadowed(),
        },
        "providers": providers,
        "resources": crate::resources::to_json(&report.resources),
        "pressure": {
            "memory_level": report.pressure.memory.as_str(),
            "memory_since": report.pressure.memory_since,
            "disk_level": report.pressure.disk.as_str(),
            "disk_since": report.pressure.disk_since,
            "cpu_level": report.pressure.cpu.as_str(),
            "cpu_since": report.pressure.cpu_since,
        },
        "next_action": next_action(report),
        "ready": report.providers.iter().filter(|provider| provider.installed()).map(|provider| provider.provider.as_str()).collect::<Vec<_>>(),
        "missing": report.providers.iter().filter(|provider| !provider.installed()).map(|provider| provider.provider.as_str()).collect::<Vec<_>>(),
        "egress": crate::egress::json(),
        "processes": processes,
        "agent_usage": report.agent_usage.iter().map(|agent| serde_json::json!({
            "provider": agent.provider,
            "pid": agent.pid,
            "rss_bytes": agent.rss_bytes,
            "cpu_percent": agent.cpu_percent,
        })).collect::<Vec<_>>(),
        "healthy": report.warnings.is_empty(),
        "warnings": report.warnings,
    })
}

fn provider_executable(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Claude => "claude",
        ProviderId::Codex => "codex",
        ProviderId::Cursor => "cursor-agent",
        ProviderId::Grok => "grok",
        ProviderId::OpenCode => "opencode",
        ProviderId::Antigravity => "agy",
    }
}

fn provider_config_file(provider: ProviderId) -> Option<PathBuf> {
    match provider {
        ProviderId::Claude => {
            Some(crate::paths::claude_global_settings_dir().join("settings.json"))
        }
        ProviderId::Codex => Some(crate::paths::codex_global_home().join("config.toml")),
        ProviderId::OpenCode => {
            let dir = crate::paths::opencode_global_config_dir();
            let json = dir.join("opencode.json");
            let jsonc = dir.join("opencode.jsonc");
            if json.is_file() || !jsonc.is_file() {
                Some(json)
            } else {
                Some(jsonc)
            }
        }
        ProviderId::Cursor | ProviderId::Grok | ProviderId::Antigravity => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutablePlatform {
    Unix,
    Windows,
}

fn suffix_list(platform: ExecutablePlatform) -> &'static [&'static str] {
    match platform {
        ExecutablePlatform::Unix => &[""],
        ExecutablePlatform::Windows => &["", ".exe", ".cmd", ".bat", ".com"],
    }
}

fn search_directory(directory: &Path, name: &str, platform: ExecutablePlatform) -> Option<PathBuf> {
    for suffix in suffix_list(platform) {
        let candidate = directory.join(format!("{name}{suffix}"));
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Directories installers write to that a Chrome-launched native host does not
/// inherit from a login shell PATH.
pub(crate) fn user_executable_dirs(
    platform: ExecutablePlatform,
    home: &Path,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    match platform {
        ExecutablePlatform::Unix => vec![
            home.join(".local").join("bin"),
            home.join(".opencode").join("bin"),
            home.join(".grok").join("bin"),
        ],
        ExecutablePlatform::Windows => {
            let mut dirs = Vec::new();
            if let Some(local) = local_app_data {
                dirs.push(
                    local
                        .join("Programs")
                        .join("OpenAI")
                        .join("Codex")
                        .join("bin"),
                );
                dirs.push(local.join("cursor-agent"));
                dirs.push(local.join("agy").join("bin"));
            }
            dirs.push(home.join(".grok").join("bin"));
            dirs.push(home.join(".opencode").join("bin"));
            dirs.push(home.join(".local").join("bin"));
            dirs
        }
    }
}

pub(crate) fn find_executable_in(
    name: &str,
    path_env: Option<&std::ffi::OsStr>,
    platform: ExecutablePlatform,
    home: &Path,
    local_app_data: Option<&Path>,
) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return is_executable_file(direct).then(|| direct.to_path_buf());
    }
    if let Some(path) = path_env {
        for directory in std::env::split_paths(path) {
            if let Some(found) = search_directory(&directory, name, platform) {
                return Some(found);
            }
        }
    }
    for directory in user_executable_dirs(platform, home, local_app_data) {
        if let Some(found) = search_directory(&directory, name, platform) {
            return Some(found);
        }
    }
    None
}

/// The absolute path for a harness program when PATH or a user install
/// directory has it, so a GUI-launched host finds binaries an installer
/// placed outside its own PATH.
pub(crate) fn resolved_program(program: &str) -> std::ffi::OsString {
    find_executable(program)
        .map(PathBuf::into_os_string)
        .unwrap_or_else(|| std::ffi::OsString::from(program))
}

pub fn find_executable(name: &str) -> Option<PathBuf> {
    let (platform, local_app_data) = if cfg!(windows) {
        (
            ExecutablePlatform::Windows,
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        )
    } else {
        (ExecutablePlatform::Unix, None)
    };
    find_executable_in(
        name,
        std::env::var_os("PATH").as_deref(),
        platform,
        &crate::paths::user_home(),
        local_app_data.as_deref(),
    )
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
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

/// A plain-language install hint for a provider whose CLI is not on PATH.
pub fn provider_install_hint(provider: ProviderId) -> String {
    format!(
        "{} is not installed. Install the {} CLI, then run `baton doctor` to check it.",
        provider.binary_name(),
        provider
    )
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// Returns the install hint only when the provider binary is missing.
pub fn missing_provider_hint(provider: ProviderId) -> Option<String> {
    find_executable(provider.binary_name())
        .is_none()
        .then(|| provider_install_hint(provider))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> DoctorReport {
        DoctorReport {
            install: InstallationCheck {
                executable: Some(PathBuf::from("/home/billy/.local/bin/baton")),
                on_path: Some(PathBuf::from("/home/billy/.local/bin/baton")),
            },
            home: PathBuf::from("/home/billy/.baton"),
            cwd: PathBuf::from("/work"),
            db_path: PathBuf::from("/home/billy/.baton/baton.sqlite"),
            db_bytes: 4096,
            thread_count: 3,
            config_file: PathBuf::from("/home/billy/.baton/config.json"),
            config_exists: true,
            default_provider: Some(ProviderId::Codex),
            configured_agents: vec![ConfiguredAgentCheck {
                name: "gemini-cli".into(),
                command: "/usr/local/bin/gemini".into(),
                executable: Some(PathBuf::from("/usr/local/bin/gemini")),
                model: Some("gemini-3".into()),
            }],
            providers: vec![
                ProviderCheck {
                    provider: ProviderId::Codex,
                    executable: Some(PathBuf::from("/usr/local/bin/codex")),
                    model: "gpt-6.1-sol".into(),
                    profile: Some("work".into()),
                    auth_mode: "subscription".into(),
                    permission_mode: "default".into(),
                    config_file: Some(PathBuf::from("/home/billy/.codex/config.toml")),
                    update: HarnessUpdate {
                        version: Some("0.179.0".into()),
                        manager: UpdateManager::SelfUpdate,
                        package: None,
                        command: Some(vec!["codex".into(), "update".into()]),
                        note: None,
                        latest: None,
                        latest_note: None,
                    },
                },
                ProviderCheck {
                    provider: ProviderId::Antigravity,
                    executable: None,
                    model: "gemini-3.8-flash-high".into(),
                    profile: None,
                    auth_mode: "subscription".into(),
                    permission_mode: "default".into(),
                    config_file: None,
                    update: HarnessUpdate::missing(),
                },
            ],
            processes: vec![ProcessCheck {
                pid: 42,
                provider: ProviderId::OpenCode,
                port: Some(4096),
                process_alive: true,
                owner_running: true,
                command_matches: true,
                start_matches: true,
            }],
            agent_usage: Vec::new(),
            pressure: crate::resources::PressureState::default(),
            resources: crate::resources::HostResources {
                cpu_count: Some(8),
                load1: Some(0.5),
                memory_total_bytes: Some(32 * 1024 * 1024 * 1024),
                memory_available_bytes: Some(16 * 1024 * 1024 * 1024),
                disk_total_bytes: Some(100 * 1024 * 1024 * 1024),
                disk_free_bytes: Some(50 * 1024 * 1024 * 1024),
            },
            warnings: vec!["antigravity is optional".into()],
        }
    }

    #[test]
    fn renders_provider_readiness_and_processes() {
        let text = render(&report());
        assert!(text.contains("baton doctor"));
        assert!(text.contains("default provider: codex"));
        assert!(text.contains("now: ready; start with"));
        assert!(text.contains("ready: codex"));
        assert!(text.contains("missing: antigravity"));
        assert!(text.contains("codex: ready (/usr/local/bin/codex)"));
        assert!(text.contains("profile=work"), "{text}");
        assert!(text.contains("antigravity: missing"));
        assert!(text.contains("profile=default"), "{text}");
        assert!(text.contains("updates:"), "{text}");
        assert!(
            text.contains("codex: version=0.179.0 | self-update | codex update"),
            "{text}"
        );
        assert!(text.contains("antigravity: missing"), "{text}");
        assert!(text.contains("processes: 1 tracked"));
        assert!(
            text.contains("resources: memory 16.0 GiB free of 32.0 GiB"),
            "{text}"
        );
        assert!(text.contains("load 0.06 per cpu (8 cpus)"), "{text}");
        assert!(text.contains("warnings:"));
    }

    #[test]
    fn a_configured_agent_without_its_command_warns() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"agents":{"my-agent":{"command":"no-such-agent-binary","model":"m-1"}}}"#,
        )
        .unwrap();
        let store = crate::store::BatonStore::memory().unwrap();
        let report = build_with_lookup(home.path(), home.path(), &store, |_| None).unwrap();
        assert_eq!(report.configured_agents.len(), 1);
        assert!(!report.configured_agents[0].installed());
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("configured agent my-agent")));
        let text = render(&report);
        assert!(text.contains("configured agents: 1"), "{text}");
        assert!(text.contains("my-agent: missing"), "{text}");
    }

    #[test]
    fn a_shadowing_baton_is_named_in_text_and_json() {
        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("current-baton");
        let shadow = home.path().join("shadow-baton");
        std::fs::write(&current, "current").unwrap();
        std::fs::write(&shadow, "shadow").unwrap();
        let store = crate::store::BatonStore::memory().unwrap();
        let snapshot = snapshot(&store).unwrap();
        let report = build_with_installation(
            home.path(),
            home.path(),
            &snapshot,
            |_| None,
            Some(current.clone()),
            Some(shadow.clone()),
        )
        .unwrap();
        assert!(report.install.shadowed());
        assert!(report.warnings.iter().any(|warning| {
            warning.contains(&shadow.display().to_string())
                && warning.contains(&current.display().to_string())
        }));
        let text = render(&report);
        assert!(text.contains("binary on PATH:"), "{text}");
        assert!(text.contains("shadowed"), "{text}");
        let value = to_json(&report);
        assert_eq!(value["install"]["shadowed"], true);
        assert_eq!(value["install"]["on_path"], shadow.display().to_string());
        assert_eq!(
            value["install"]["executable"],
            current.display().to_string()
        );
    }

    #[test]
    fn a_matching_baton_on_path_is_not_shadowed() {
        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("baton");
        std::fs::write(&current, "current").unwrap();
        let store = crate::store::BatonStore::memory().unwrap();
        let snapshot = snapshot(&store).unwrap();
        let report = build_with_installation(
            home.path(),
            home.path(),
            &snapshot,
            |_| None,
            Some(current.clone()),
            Some(current.clone()),
        )
        .unwrap();
        assert!(!report.install.shadowed());
        assert!(!report
            .warnings
            .iter()
            .any(|warning| warning.contains("baton on PATH is")));
        assert!(render(&report).contains("(current)"));
        assert_eq!(to_json(&report)["install"]["shadowed"], false);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_current_binary_is_not_shadowed() {
        let home = tempfile::tempdir().unwrap();
        let current = home.path().join("baton");
        let link = home.path().join("baton-link");
        std::fs::write(&current, "current").unwrap();
        std::os::unix::fs::symlink(&current, &link).unwrap();
        let store = crate::store::BatonStore::memory().unwrap();
        let snapshot = snapshot(&store).unwrap();
        let report = build_with_installation(
            home.path(),
            home.path(),
            &snapshot,
            |_| None,
            Some(current),
            Some(link),
        )
        .unwrap();
        assert!(!report.install.shadowed());
    }

    #[test]
    fn json_exposes_stable_schema() {
        let value = to_json(&report());
        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["config"]["default_provider"], "codex");
        assert_eq!(value["db"]["thread_count"], 3);
        assert_eq!(value["configured_agents"][0]["name"], "gemini-cli");
        assert_eq!(value["configured_agents"][0]["installed"], true);
        assert_eq!(value["configured_agents"][0]["model"], "gemini-3");
        assert_eq!(value["providers"][0]["provider"], "codex");
        assert_eq!(value["providers"][0]["installed"], true);
        assert_eq!(value["providers"][0]["profile"], "work");
        assert_eq!(value["providers"][1]["installed"], false);
        assert_eq!(value["providers"][1]["profile"], serde_json::Value::Null);
        assert_eq!(value["providers"][0]["update"]["version"], "0.179.0");
        assert_eq!(value["providers"][0]["update"]["manager"], "self-update");
        assert_eq!(
            value["providers"][0]["update"]["command_line"],
            "codex update"
        );
        assert_eq!(value["providers"][1]["update"]["note"], "not installed");
        assert_eq!(
            value["next_action"],
            "ready; start with `baton` or `baton exec`"
        );
        assert_eq!(value["ready"], serde_json::json!(["codex"]));
        assert_eq!(value["missing"], serde_json::json!(["antigravity"]));
        assert_eq!(value["processes"][0]["pid"], 42);
        assert_eq!(value["resources"]["cpu_count"], 8);
        assert_eq!(value["resources"]["memory_level"], "none");
        assert_eq!(value["resources"]["disk_level"], "none");
        assert_eq!(value["healthy"], false);
        let egress = value["egress"].as_array().expect("egress inventory");
        assert!(egress
            .iter()
            .any(|path| path["name"] == "handoff" && path["reach"] == "delegated"));
        assert!(egress
            .iter()
            .any(|path| path["name"] == "MCP stdio server" && path["reach"] == "local"));
    }

    #[test]
    fn unread_resources_report_unknown_levels() {
        let home = tempfile::tempdir().unwrap();
        let mut unread = report();
        unread.resources = crate::resources::HostResources::default();
        unread.pressure = crate::resources::observe_pressure(
            home.path(),
            &unread.resources,
            "2027-01-02T00:00:00.000Z",
        );
        let value = to_json(&unread);
        assert_eq!(value["resources"]["memory_level"], "unknown");
        assert_eq!(value["resources"]["disk_level"], "unknown");
        assert_eq!(value["resources"]["cpu_level"], "unknown");
        assert_eq!(value["resources"]["worst_level"], "unknown");
        assert_eq!(value["pressure"]["memory_level"], "unknown");
        assert_eq!(value["pressure"]["disk_level"], "unknown");
        assert_eq!(value["pressure"]["cpu_level"], "unknown");
        assert!(value["pressure"]["memory_since"].is_null());
        let text = render(&unread);
        assert!(
            text.contains("resources: memory unavailable | disk unavailable | load unavailable"),
            "{text}"
        );
    }

    #[test]
    fn next_action_covers_setup_states() {
        let mut no_harness = report();
        for provider in &mut no_harness.providers {
            provider.executable = None;
        }
        assert!(next_action(&no_harness).contains("install at least one harness"));

        let mut missing_default = report();
        missing_default.default_provider = Some(ProviderId::Antigravity);
        assert!(next_action(&missing_default).contains("baton default codex"));

        let mut stale_process = report();
        stale_process.processes[0].owner_running = false;
        assert!(next_action(&stale_process).contains("baton ps"));

        assert!(next_action(&report()).starts_with("ready"));
    }

    #[cfg(unix)]
    fn write_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn find_executable_in_keeps_path_order_and_falls_back_to_user_dirs() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let user_bin = home.path().join(".local/bin/codex");
        let path_bin = bin.path().join("codex");
        write_executable(&user_bin);
        write_executable(&path_bin);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            find_executable_in(
                "codex",
                Some(bin.path().as_os_str()),
                ExecutablePlatform::Unix,
                home.path(),
                None,
            )
            .as_deref(),
            Some(path_bin.as_path())
        );
        assert_eq!(
            find_executable_in(
                "codex",
                Some(empty.path().as_os_str()),
                ExecutablePlatform::Unix,
                home.path(),
                None,
            )
            .as_deref(),
            Some(user_bin.as_path())
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_user_dirs_cover_installer_locations() {
        let home = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        for (relative, name) in [
            (".local/bin/claude", "claude"),
            (".opencode/bin/opencode", "opencode"),
            (".grok/bin/grok", "grok"),
        ] {
            let path = home.path().join(relative);
            write_executable(&path);
            assert_eq!(
                find_executable_in(
                    name,
                    Some(empty.path().as_os_str()),
                    ExecutablePlatform::Unix,
                    home.path(),
                    None,
                )
                .as_deref(),
                Some(path.as_path()),
                "{relative}"
            );
        }
    }

    #[test]
    fn windows_user_dirs_cover_installer_locations() {
        let home = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let cases = [
            (
                local.path().join("Programs/OpenAI/Codex/bin/codex.exe"),
                "codex",
            ),
            (
                local.path().join("cursor-agent/cursor-agent.cmd"),
                "cursor-agent",
            ),
            (local.path().join("agy/bin/agy.exe"), "agy"),
            (home.path().join(".grok/bin/grok.exe"), "grok"),
            (home.path().join(".opencode/bin/opencode.exe"), "opencode"),
            (home.path().join(".local/bin/claude.exe"), "claude"),
        ];
        for (path, _name) in &cases {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        for (path, name) in &cases {
            assert_eq!(
                find_executable_in(
                    name,
                    Some(empty.path().as_os_str()),
                    ExecutablePlatform::Windows,
                    home.path(),
                    Some(local.path()),
                )
                .as_deref(),
                Some(path.as_path()),
                "{name}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn find_executable_requires_the_execute_bit() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let plain = root.path().join("baton-doctor-plain");
        std::fs::write(&plain, "#!/bin/sh\n").unwrap();
        assert!(!is_executable_file(&plain));
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&plain));
    }

    #[test]
    fn missing_provider_hint_names_the_binary_and_the_next_step() {
        let hint = provider_install_hint(ProviderId::Cursor);
        assert!(hint.contains("cursor-agent"), "{hint}");
        assert!(hint.contains("baton doctor"), "{hint}");
    }

    #[test]
    fn version_lines_parse_the_first_version_token() {
        assert_eq!(
            parse_version_line("2.1.352 (Claude Code)").as_deref(),
            Some("2.1.352")
        );
        assert_eq!(
            parse_version_line("codex-cli 0.179.0").as_deref(),
            Some("0.179.0")
        );
        assert_eq!(
            parse_version_line("grok 1.20260912.1").as_deref(),
            Some("1.20260912.1")
        );
        assert_eq!(parse_version_line("1.19.6").as_deref(), Some("1.19.6"));
        assert_eq!(
            parse_version_line("v2.0.0-beta.1").as_deref(),
            Some("2.0.0-beta.1")
        );
        assert_eq!(
            parse_version_line("tool has no version").as_deref(),
            Some("tool has no version")
        );
        assert_eq!(parse_version_line("   "), None);
    }

    #[cfg(unix)]
    #[test]
    fn probe_version_rejects_a_nonzero_exit() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok");
        crate::test_support::write_executable(&ok, "#!/bin/sh\necho 'codex-cli 0.179.0'\n");
        assert_eq!(
            probe_version_with_timeout(&ok, std::time::Duration::from_secs(5)).as_deref(),
            Some("0.179.0")
        );
        let bad = dir.path().join("bad");
        crate::test_support::write_executable(
            &bad,
            "#!/bin/sh\necho 'missing shared library'\nexit 7\n",
        );
        assert_eq!(
            probe_version_with_timeout(&bad, std::time::Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn a_cellar_path_names_its_formula() {
        assert_eq!(
            cellar_formula(Path::new("/opt/homebrew/Cellar/grok/0.9.2_2/bin/grok")).as_deref(),
            Some("grok")
        );
        assert_eq!(
            cellar_formula(Path::new(
                "/home/linuxbrew/.linuxbrew/Cellar/opencode/1.0/bin/opencode"
            ))
            .as_deref(),
            Some("opencode")
        );
        assert_eq!(cellar_formula(Path::new("/usr/local/bin/codex")), None);
    }

    #[cfg(unix)]
    fn fake_binary(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_npm_package_is_named_from_its_package_json() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("lib/node_modules/@openai/codex");
        std::fs::create_dir_all(package.join("bin")).unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"@openai/codex","version":"9.9.9"}"#,
        )
        .unwrap();
        let binary = package.join("bin/codex");
        fake_binary(&binary, "#!/bin/sh\nprintf 'codex-cli 9.9.9\\n'\n");
        let update = detect_harness_update(ProviderId::Codex, &binary);
        assert_eq!(update.version.as_deref(), Some("9.9.9"));
        assert_eq!(update.manager, UpdateManager::Npm);
        assert_eq!(update.package.as_deref(), Some("@openai/codex"));
        assert_eq!(
            update.command_line().as_deref(),
            Some("npm install -g @openai/codex@latest")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_pnpm_package_plans_the_pnpm_command() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join(".pnpm/global/5/node_modules/open-code");
        std::fs::create_dir_all(package.join("bin")).unwrap();
        std::fs::write(package.join("package.json"), r#"{"name":"open-code"}"#).unwrap();
        let binary = package.join("bin/open-code");
        fake_binary(&binary, "#!/bin/sh\nprintf 'open-code 1.2.3\\n'\n");
        let update = detect_harness_update(ProviderId::OpenCode, &binary);
        assert_eq!(update.manager, UpdateManager::Pnpm);
        assert_eq!(
            update.command_line().as_deref(),
            Some("pnpm add -g open-code@latest")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_homebrew_harness_plans_brew_upgrade() {
        let root = tempfile::tempdir().unwrap();
        let formula = root.path().join("Cellar/grok/0.9.2_2/bin");
        std::fs::create_dir_all(&formula).unwrap();
        let binary = formula.join("grok");
        fake_binary(&binary, "#!/bin/sh\nprintf 'grok 1.20260912.1\\n'\n");
        let update = detect_harness_update(ProviderId::Grok, &binary);
        assert_eq!(update.version.as_deref(), Some("1.20260912.1"));
        assert_eq!(update.manager, UpdateManager::Homebrew);
        assert_eq!(update.package.as_deref(), Some("grok"));
        assert_eq!(update.command_line().as_deref(), Some("brew upgrade grok"));
    }

    #[cfg(unix)]
    #[test]
    fn a_standalone_codex_updates_itself() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("codex");
        fake_binary(&binary, "#!/bin/sh\nprintf 'codex-cli 0.179.0\\n'\n");
        let update = detect_harness_update(ProviderId::Codex, &binary);
        assert_eq!(update.version.as_deref(), Some("0.179.0"));
        assert_eq!(update.manager, UpdateManager::SelfUpdate);
        assert_eq!(
            update.command_line(),
            Some(format!("{} update", binary.display()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unrecognized_install_names_its_reason() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("cursor-agent");
        fake_binary(&binary, "#!/bin/sh\nprintf 'cursor-agent 1.2.3\\n'\n");
        let update = detect_harness_update(ProviderId::Cursor, &binary);
        assert_eq!(update.manager, UpdateManager::Unknown);
        assert!(update
            .note
            .as_deref()
            .is_some_and(|note| note.contains("vendor installer")));
    }

    #[cfg(unix)]
    #[test]
    fn a_self_update_runs_its_command_and_reads_the_new_version() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("codex");
        fake_binary(
            &binary,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then cat \"$0.version\" 2>/dev/null || echo 'codex-cli 1.0.0'; exit 0; fi\nif [ \"$1\" = \"update\" ]; then printf 'codex-cli 2.0.0\\n' > \"$0.version\"; echo 'updated codex'; exit 0; fi\nexit 3\n",
        );
        let update = detect_harness_update(ProviderId::Codex, &binary);
        assert_eq!(update.version.as_deref(), Some("1.0.0"));
        let run = run_harness_update(ProviderId::Codex, &binary, &update, root.path()).unwrap();
        assert!(run.success, "{run:?}");
        assert_eq!(run.status, Some(0));
        assert!(run.output.contains("updated codex"), "{run:?}");
        assert_eq!(run.version.as_deref(), Some("2.0.0"));
        assert_eq!(run.summary(), "updated codex to 2.0.0");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_update_keeps_its_exit_code_and_stderr() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("codex");
        fake_binary(
            &binary,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'codex-cli 1.0.0'; exit 0; fi\nif [ \"$1\" = \"update\" ]; then echo 'permission denied' >&2; exit 7; fi\nexit 3\n",
        );
        let update = detect_harness_update(ProviderId::Codex, &binary);
        let run = run_harness_update(ProviderId::Codex, &binary, &update, root.path()).unwrap();
        assert!(!run.success, "{run:?}");
        assert_eq!(run.status, Some(7));
        assert!(run.output.contains("permission denied"), "{run:?}");
        assert!(run.summary().contains("exit 7"), "{run:?}");
    }

    #[test]
    fn an_update_without_a_command_names_the_reason() {
        let root = tempfile::tempdir().unwrap();
        let update = HarnessUpdate {
            version: None,
            manager: UpdateManager::Unknown,
            package: None,
            command: None,
            note: Some("no known package manager".into()),
            latest: None,
            latest_note: None,
        };
        let error = run_harness_update(
            ProviderId::Cursor,
            &root.path().join("cursor-agent"),
            &update,
            root.path(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no known package manager"), "{error}");
    }

    #[test]
    fn a_long_update_output_keeps_its_tail() {
        let text = (1..=100)
            .map(|number| format!("line {number}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = bounded_tail(&text, 4096, 5);
        assert_eq!(tail, "line 96\nline 97\nline 98\nline 99\nline 100");
        let small = bounded_tail("abcdef", 3, 10);
        assert_eq!(small, "def");
    }

    #[cfg(unix)]
    #[test]
    fn a_focused_report_names_the_version_and_update_command() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("codex");
        fake_binary(&binary, "#!/bin/sh\nprintf 'codex-cli 0.179.0\\n'\n");
        let mut fixture = report();
        fixture.providers[0].executable = Some(binary);
        fixture.providers[0].update = detect_harness_update(
            ProviderId::Codex,
            &fixture.providers[0].executable.clone().unwrap(),
        );
        let text = render_provider(&fixture, ProviderId::Codex);
        assert!(text.contains("baton doctor | codex"), "{text}");
        assert!(text.contains("version: 0.179.0"), "{text}");
        assert!(text.contains("install: self-update"), "{text}");
        assert!(text.contains("update: "), "{text}");
        assert!(
            text.contains("auth: subscription | mode: default"),
            "{text}"
        );
    }

    #[test]
    fn a_latest_release_names_an_update_or_up_to_date() {
        let mut update = HarnessUpdate {
            version: Some("8.8.8".into()),
            manager: UpdateManager::Npm,
            package: Some("@probe/codex".into()),
            command: Some(vec![
                "npm".into(),
                "install".into(),
                "-g".into(),
                "@probe/codex@latest".into(),
            ]),
            note: None,
            latest: Some("9.9.9".into()),
            latest_note: None,
        };
        assert_eq!(
            latest_line(&update).as_deref(),
            Some("latest: 9.9.9 (update available)")
        );
        update.latest = Some("8.8.8".into());
        assert_eq!(
            latest_line(&update).as_deref(),
            Some("latest: 8.8.8 (up to date)")
        );
        update.latest = Some("v8.8.8".into());
        assert_eq!(
            latest_line(&update).as_deref(),
            Some("latest: v8.8.8 (up to date)")
        );
        update.latest = None;
        update.latest_note = Some("npm not on PATH".into());
        assert_eq!(
            latest_line(&update).as_deref(),
            Some("latest: unknown (npm not on PATH)")
        );
    }

    #[test]
    fn a_brew_formula_keeps_its_stable_version() {
        let output = r#"{"formulae":[{"versions":{"stable":"0.4.370"}}]}"#;
        assert_eq!(brew_stable(output).as_deref(), Some("0.4.370"));
        assert!(brew_stable("{}").is_none());
        assert!(brew_stable("not json").is_none());
        assert!(brew_stable(r#"{"formulae":[{"versions":{"stable":"  "}}]}"#).is_none());
    }

    #[test]
    fn a_self_update_names_why_latest_is_unknown() {
        let update = HarnessUpdate {
            version: Some("1.0.0".into()),
            manager: UpdateManager::SelfUpdate,
            package: None,
            command: Some(vec!["codex".into(), "update".into()]),
            note: None,
            latest: None,
            latest_note: None,
        };
        let (latest, note) = probe_latest(&update);
        assert!(latest.is_none());
        assert!(
            note.unwrap_or_default().contains("vendor CLI"),
            "the note must say why no release query exists"
        );
    }
}
