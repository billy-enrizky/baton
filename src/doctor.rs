//! Read-only environment and provider readiness report for humans and agents.

use anyhow::Result;
use std::path::{Path, PathBuf};

use crate::config::{get_default_provider, load_config_file, resolve_config};
use crate::process::probe;
use crate::store::BatonStore;
use crate::types::ProviderId;

pub const SCHEMA_VERSION: u32 = 1;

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

pub fn build(home: &Path, cwd: &Path, store: &BatonStore) -> Result<DoctorReport> {
    build_with_installation(
        home,
        cwd,
        store,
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
    build_with_installation(home, cwd, store, lookup, None, None)
}

fn build_with_installation(
    home: &Path,
    cwd: &Path,
    store: &BatonStore,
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
        });
    }

    let db_path = home.join("baton.sqlite");
    let db_bytes = std::fs::metadata(&db_path).map(|meta| meta.len()).unwrap_or(0);
    let thread_count = store.list_threads(None)?.len();
    let config_file = home.join("config.json");
    let config_exists = config_file.is_file();
    let default_provider = get_default_provider(home);
    let processes = store
        .list_provider_processes()?
        .into_iter()
        .map(|row| {
            let state = probe(&row);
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
        if let Some(provider) = report.providers.iter().find(|provider| provider.provider == default) {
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
            if report.config_exists { "present" } else { "missing" }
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
    ];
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
                process.port.map(|port| port.to_string()).unwrap_or_else(|| "-".to_string()),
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
        ProviderId::Claude => Some(crate::paths::claude_global_settings_dir().join("settings.json")),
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

pub fn find_executable(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return is_executable_file(direct).then(|| direct.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for suffix in executable_suffixes() {
            let candidate = directory.join(format!("{name}{suffix}"));
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn executable_suffixes() -> &'static [&'static str] {
    if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat", ".com"]
    } else {
        &[""]
    }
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
                },
                ProviderCheck {
                    provider: ProviderId::Antigravity,
                    executable: None,
                    model: "gemini-3.8-flash-high".into(),
                    profile: None,
                    auth_mode: "subscription".into(),
                    permission_mode: "default".into(),
                    config_file: None,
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
        let report = build_with_installation(
            home.path(),
            home.path(),
            &store,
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
        let report = build_with_installation(
            home.path(),
            home.path(),
            &store,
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
        let report = build_with_installation(
            home.path(),
            home.path(),
            &store,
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
        assert_eq!(value["next_action"], "ready; start with `baton` or `baton exec`");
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
}
