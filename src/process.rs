use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
#[cfg(unix)]
use std::time::{Duration, Instant};

use crate::store::{BatonStore, ProviderProcess, ProviderProcessRow};
use crate::types::ProviderId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessState {
    pub alive: bool,
    pub owner_running: bool,
    pub command: Option<String>,
    pub command_matches: bool,
    pub process_start: Option<String>,
    pub start_matches: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub command: Option<String>,
    pub start: Option<String>,
}

#[derive(Debug, Default)]
pub struct ReapReport {
    pub reaped: Vec<ProviderProcessRow>,
    pub already_gone: usize,
    pub live_owners: usize,
    pub identity_mismatches: Vec<(ProviderProcessRow, String)>,
    pub unverifiable: usize,
    pub errors: Vec<String>,
}

impl ReapReport {
    pub fn summary(&self) -> Option<String> {
        if self.reaped.is_empty() {
            return None;
        }
        let pids = self
            .reaped
            .iter()
            .map(|row| row.pid.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "reaped {} orphaned provider process(es): {pids}",
            self.reaped.len()
        ))
    }
}

/// A small recorder passed into provider spawners. It is intentionally
/// independent of the engine so a child can be registered at the exact point
/// it is spawned, before a turn can hold the adapter mutex.
#[derive(Clone)]
pub struct ProcessRecorder {
    store: Option<Arc<Mutex<BatonStore>>>,
    cwd: String,
    owner_start: Arc<OnceLock<Option<String>>>,
}

impl ProcessRecorder {
    pub fn new(store: Arc<Mutex<BatonStore>>, cwd: impl Into<String>) -> Self {
        Self {
            store: Some(store),
            cwd: cwd.into(),
            owner_start: Arc::new(OnceLock::new()),
        }
    }

    pub fn disabled() -> Self {
        Self {
            store: None,
            cwd: String::new(),
            owner_start: Arc::new(OnceLock::new()),
        }
    }

    pub fn record(
        &self,
        pid: u32,
        provider: ProviderId,
        port: Option<u16>,
        fallback_command: &str,
    ) -> Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let owner_pid = std::process::id();
        let identities = crate::process::identities(&[pid, owner_pid]);
        #[cfg(unix)]
        let child = identities
            .get(&pid)
            .cloned()
            .or_else(|| crate::process::identity(pid));
        #[cfg(unix)]
        let child = match child {
            Some(child)
                if child
                    .command
                    .as_deref()
                    .is_some_and(|command| !command.is_empty())
                    && child.start.is_some() =>
            {
                child
            }
            _ => {
                if std::env::var_os("BATON_DEBUG_PROCESS").is_some() {
                    eprintln!(
                        "baton: provider process {pid} could not be verified for {fallback_command}; relying on the watchdog"
                    );
                }
                return Ok(());
            }
        };
        #[cfg(not(unix))]
        let child = ProcessIdentity {
            command: Some(fallback_command.to_string()),
            start: None,
        };
        let command = child.command.clone().unwrap_or_default();
        let owner_start = identities
            .get(&owner_pid)
            .and_then(|identity| identity.start.clone())
            .or_else(|| {
                self.owner_start
                    .get_or_init(crate::process::current_process_start)
                    .clone()
            });
        let store = store
            .lock()
            .map_err(|_| anyhow::anyhow!("baton store lock poisoned"))?;
        let host_id = store.host_id().map(str::to_string);
        store.record_provider_process(&ProviderProcess {
            pid,
            provider,
            port,
            command: &command,
            process_start: child.start.as_deref(),
            cwd: &self.cwd,
            owner_pid,
            owner_start: owner_start.as_deref(),
            host_id: host_id.as_deref(),
        })
    }

    pub fn forget(&self, pid: u32) {
        let Some(store) = &self.store else {
            return;
        };
        if let Ok(store) = store.lock() {
            let _ = store.remove_provider_process(pid);
        }
    }
}

static CURRENT_PROCESS_START: OnceLock<String> = OnceLock::new();

/// The current process cannot change its own start identity. Cache the first
/// successful lookup so every turn and ownership check does not spawn another
/// `ps`. A failed lookup stays uncached and can be retried.
pub fn current_process_start() -> Option<String> {
    if let Some(start) = CURRENT_PROCESS_START.get() {
        return Some(start.clone());
    }
    let start = process_start(std::process::id())?;
    let _ = CURRENT_PROCESS_START.set(start);
    CURRENT_PROCESS_START.get().cloned()
}

#[cfg(unix)]
fn owner_running(row: &ProviderProcessRow) -> bool {
    process_identity_alive(row.owner_pid, row.owner_start.as_deref())
}

#[cfg(not(unix))]
fn owner_running(row: &ProviderProcessRow) -> bool {
    pid_alive(row.owner_pid)
}

pub fn probe(row: &ProviderProcessRow) -> ProcessState {
    let alive = pid_alive(row.pid);
    // One process-table sample keeps the command and start time from
    // disagreeing if the process table is slow or the row is being observed
    // while the child exits.
    let identity = identity(row.pid);
    let command = identity
        .as_ref()
        .and_then(|identity| identity.command.clone());
    let process_start = identity
        .as_ref()
        .and_then(|identity| identity.start.clone());
    ProcessState {
        alive,
        owner_running: owner_running(row),
        command_matches: command.as_deref() == Some(row.command.as_str()),
        start_matches: row
            .process_start
            .as_deref()
            .is_some_and(|start| process_start.as_deref() == Some(start)),
        process_start,
        command,
    }
}

/// Reaps provider children whose owning baton process is gone. A row is only
/// eligible when the live process's command line and recorded start time both
/// still match. A missing start time is not proof of identity, so that row is
/// kept and reported instead of killed. A reused PID or a different process is
/// left alone.
#[cfg(unix)]
fn reap_rows(
    store: &BatonStore,
    rows: Vec<ProviderProcessRow>,
    skip_live_owners: bool,
) -> Result<ReapReport> {
    let mut report = ReapReport::default();
    let current_pid = std::process::id();
    for row in rows {
        if skip_live_owners {
            let owner_alive = match row.owner_start.as_deref() {
                Some(start) => process_identity_alive(row.owner_pid, Some(start)),
                None => row.owner_pid == current_pid || pid_alive(row.owner_pid),
            };
            if owner_alive {
                report.live_owners += 1;
                continue;
            }
        }
        if !pid_alive(row.pid) {
            store.remove_provider_process(row.pid)?;
            report.already_gone += 1;
            continue;
        }
        let command = command_line(row.pid);
        match command {
            Some(actual) if actual != row.command => {
                // The PID now belongs to a different command. The row is
                // stale, but the process is not ours to stop.
                store.remove_provider_process(row.pid)?;
                report.identity_mismatches.push((row, actual));
            }
            Some(_) if row.process_start.is_none() => {
                // Without a recorded start time, KILL could hit a reused PID.
                // Keep the row for a human, and never signal it.
                report.unverifiable += 1;
            }
            Some(actual) => match terminate_verified(&row) {
                TerminateOutcome::Gone => {
                    store.remove_provider_process(row.pid)?;
                    report.reaped.push(row);
                }
                TerminateOutcome::IdentityChanged => {
                    store.remove_provider_process(row.pid)?;
                    report.identity_mismatches.push((row, actual));
                }
                TerminateOutcome::Failed => {
                    report.errors.push(format!(
                        "could not stop provider process {} ({})",
                        row.pid, row.provider
                    ));
                }
            },
            None => {
                // The process exists but its command line is not readable.
                // Keep the row and do nothing; guessing here is unsafe.
                report.unverifiable += 1;
            }
        }
    }
    Ok(report)
}

#[cfg(unix)]
pub fn reap_orphans(store: &BatonStore) -> Result<ReapReport> {
    reap_rows(store, store.list_provider_processes()?, true)
}

/// Stops every recorded provider child owned by this process. The TUI calls
/// it after its engine joins, so a quit leaves no child row behind even when
/// an adapter never reached its cleanup closure.
#[cfg(unix)]
pub fn terminate_own_children(store: &BatonStore) -> Result<ReapReport> {
    let owner_pid = std::process::id();
    let owner_start = current_process_start();
    let rows = store
        .list_provider_processes()?
        .into_iter()
        .filter(|row| row.owner_pid == owner_pid)
        .filter(|row| match owner_start.as_deref() {
            Some(start) => row
                .owner_start
                .as_deref()
                .is_none_or(|owner| owner == start),
            None => true,
        })
        .collect();
    reap_rows(store, rows, false)
}

#[cfg(not(unix))]
pub fn terminate_own_children(_store: &BatonStore) -> Result<ReapReport> {
    Ok(ReapReport::default())
}

/// Stops every recorded provider child that belongs to one host generation.
/// Each child still has to pass the recorded command and start-time identity
/// check before any signal is sent.
#[cfg(unix)]
pub fn terminate_host_children(store: &BatonStore, host_id: &str) -> Result<ReapReport> {
    let rows = store
        .list_provider_processes()?
        .into_iter()
        .filter(|row| row.host_id.as_deref() == Some(host_id))
        .collect();
    reap_rows(store, rows, false)
}

#[cfg(not(unix))]
pub fn reap_orphans(_store: &BatonStore) -> Result<ReapReport> {
    Ok(ReapReport::default())
}

#[cfg(not(unix))]
pub fn terminate_host_children(_store: &BatonStore, _host_id: &str) -> Result<ReapReport> {
    Ok(ReapReport::default())
}

/// One process sample: resident memory and CPU percent as `ps` reports them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcessUsage {
    pub rss_bytes: u64,
    pub cpu_percent: f64,
}

#[cfg(unix)]
pub fn usage(pid: u32) -> Option<ProcessUsage> {
    if pid == 0 {
        return None;
    }
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "rss=", "-o", "pcpu="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_usage(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(not(unix))]
pub fn usage(_pid: u32) -> Option<ProcessUsage> {
    None
}

/// Parses one `ps -o rss= -o pcpu=` row. RSS is in KiB on macOS and Linux.
pub fn parse_usage(text: &str) -> Option<ProcessUsage> {
    let mut parts = text.split_whitespace();
    let rss_kib: u64 = parts.next()?.parse().ok()?;
    let cpu_percent: f64 = parts.next()?.parse().ok()?;
    Some(ProcessUsage {
        rss_bytes: rss_kib * 1024,
        cpu_percent,
    })
}

#[cfg(unix)]
pub fn identities(pids: &[u32]) -> HashMap<u32, ProcessIdentity> {
    let mut seen = Vec::new();
    for pid in pids.iter().copied().filter(|pid| *pid != 0) {
        if !seen.contains(&pid) {
            seen.push(pid);
        }
    }
    if seen.is_empty() {
        return HashMap::new();
    }
    let pid_list = seen
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let output = std::process::Command::new("ps")
        .args([
            "-ww",
            "-p",
            pid_list.as_str(),
            "-o",
            "pid=",
            "-o",
            "lstart=",
            "-o",
            "command=",
        ])
        .output();
    let Ok(output) = output else {
        return HashMap::new();
    };
    if !output.status.success() {
        return HashMap::new();
    }
    parse_identity_lines(&String::from_utf8_lossy(&output.stdout), &seen)
}

#[cfg(unix)]
fn parse_identity_lines(output: &str, wanted: &[u32]) -> HashMap<u32, ProcessIdentity> {
    let mut identities = HashMap::new();
    for line in output.lines() {
        let mut fields = line.trim_start().splitn(2, char::is_whitespace);
        let Some(pid) = fields.next().and_then(|pid| pid.parse::<u32>().ok()) else {
            continue;
        };
        if !wanted.contains(&pid) {
            continue;
        }
        let Some(identity) = fields.next().and_then(parse_identity_line) else {
            continue;
        };
        identities.insert(pid, identity);
    }
    identities
}

#[cfg(unix)]
pub fn identity(pid: u32) -> Option<ProcessIdentity> {
    identities(&[pid]).remove(&pid)
}

#[cfg(unix)]
fn parse_identity_line(line: &str) -> Option<ProcessIdentity> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut fields = 0_u8;
    let mut in_field = false;
    let mut command_start = None;
    for (index, character) in line.char_indices() {
        if character.is_whitespace() {
            if in_field {
                in_field = false;
                if fields == 5 {
                    command_start = Some(index);
                    break;
                }
            }
        } else if !in_field {
            in_field = true;
            fields += 1;
        }
    }
    let command_start = command_start?;
    let start = line[..command_start].trim_end().to_string();
    if start.is_empty() {
        return None;
    }
    let command = line[command_start..].trim();
    Some(ProcessIdentity {
        command: (!command.is_empty()).then(|| command.to_string()),
        start: Some(start),
    })
}

#[cfg(unix)]
pub fn command_line(pid: u32) -> Option<String> {
    identity(pid)?.command
}

#[cfg(unix)]
pub fn process_start(pid: u32) -> Option<String> {
    identity(pid)?.start
}

#[cfg(windows)]
fn windows_process_info(pid: u32) -> Option<(u64, bool)> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;
    let got_times =
        unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } != 0;
    let mut exit_code = 0_u32;
    let got_exit = unsafe { GetExitCodeProcess(handle, &mut exit_code) } != 0;
    unsafe { CloseHandle(handle) };
    if !got_times || !got_exit {
        return None;
    }
    let start = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    Some((start, exit_code == STILL_ACTIVE as u32))
}

#[cfg(windows)]
pub fn identities(pids: &[u32]) -> HashMap<u32, ProcessIdentity> {
    let mut map = HashMap::new();
    for &pid in pids {
        if let Some(identity) = identity(pid) {
            map.insert(pid, identity);
        }
    }
    map
}

#[cfg(windows)]
pub fn identity(pid: u32) -> Option<ProcessIdentity> {
    windows_process_info(pid).map(|(start, _)| ProcessIdentity {
        command: None,
        start: Some(format!("win:{start}")),
    })
}

#[cfg(windows)]
pub fn command_line(_pid: u32) -> Option<String> {
    None
}

#[cfg(windows)]
pub fn process_start(pid: u32) -> Option<String> {
    windows_process_info(pid).map(|(start, _)| format!("win:{start}"))
}

#[cfg(not(any(unix, windows)))]
pub fn identities(_pids: &[u32]) -> HashMap<u32, ProcessIdentity> {
    HashMap::new()
}

#[cfg(not(any(unix, windows)))]
pub fn identity(_pid: u32) -> Option<ProcessIdentity> {
    None
}

#[cfg(not(any(unix, windows)))]
pub fn command_line(_pid: u32) -> Option<String> {
    None
}

#[cfg(not(any(unix, windows)))]
pub fn process_start(_pid: u32) -> Option<String> {
    None
}

/// True only when the PID is live and its start time still matches the
/// identity recorded by the original owner. Used to avoid reconciling a run
/// whose orchestrator is still active in another Baton process.
#[cfg(unix)]
pub fn process_identity_alive(pid: u32, expected_start: Option<&str>) -> bool {
    if pid == 0 {
        return false;
    }
    // One process-table query, so a process that dies between two calls cannot
    // look alive: an unreadable or missing identity means this is not our
    // recorded owner.
    let Some((state, start)) = process_state_and_start(pid) else {
        // Without a recorded start, keep the conservative rule: an
        // unreadable process table must not make a live owner look dead.
        return expected_start.is_none() && pid_alive(pid);
    };
    if !state_is_live(&state) {
        return false;
    }
    match expected_start {
        Some(expected) => start.as_deref() == Some(expected),
        None => true,
    }
}

/// macOS reports a process that is being torn down as `?Es` before it becomes
/// a zombie, so an exiting or unknown state counts as gone. An exiting owner
/// cannot be the live owner of a turn or a run.
#[cfg(unix)]
fn state_is_live(state: &str) -> bool {
    let Some(first) = state.chars().next() else {
        return false;
    };
    !matches!(first, 'Z' | '?') && !state.contains('E')
}

#[cfg(unix)]
fn process_state_and_start(pid: u32) -> Option<(String, Option<String>)> {
    let output = std::process::Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "stat=,lstart="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.trim();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.splitn(2, char::is_whitespace);
    let state = parts.next().unwrap_or("").to_string();
    let start = parts
        .next()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    Some((state, start))
}

#[cfg(windows)]
pub fn process_identity_alive(pid: u32, expected_start: Option<&str>) -> bool {
    let Some((start, alive)) = windows_process_info(pid) else {
        return false;
    };
    if !alive {
        return false;
    }
    match expected_start {
        Some(expected) => format!("win:{start}") == expected,
        None => true,
    }
}

/// Without a process identity API, assume the owner is live so a running run
/// is never clobbered by a different Baton process.
#[cfg(not(any(unix, windows)))]
pub fn process_identity_alive(pid: u32, _expected_start: Option<&str>) -> bool {
    pid != 0
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // `kill -0` still succeeds for a zombie that its parent has not waited
    // on. Treat a zombie as gone so a crashed child can be reaped without
    // relying on the new parent's wait timing.
    let output = std::process::Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "stat="])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
            state_is_live(&state)
        }
        Ok(_) => false,
        Err(_) => std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false),
    }
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    windows_process_info(pid).is_some_and(|(_, alive)| alive)
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn send_signal(pid: u32, signal: &str) -> bool {
    std::process::Command::new("kill")
        .args([signal, &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn send_group_signal(pgid: u32, signal: &str) -> bool {
    std::process::Command::new("kill")
        .args([signal, "--", &format!("-{pgid}")])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn group_alive(pgid: u32) -> bool {
    let Ok(output) = std::process::Command::new("ps")
        .args(["-eo", "pgid=,stat="])
        .output()
    else {
        return true;
    };
    if !output.status.success() {
        return true;
    }
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let mut fields = line.split_whitespace();
        let Some(group) = fields.next() else {
            return false;
        };
        let Some(state) = fields.next() else {
            return false;
        };
        group.parse::<u32>() == Ok(pgid) && !state.starts_with('Z')
    })
}

/// Stops every process in a worker's process group. The worker runs `baton
/// exec` in its own group, so its provider child dies with it.
#[cfg(unix)]
pub fn terminate_group(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    let _ = send_group_signal(pgid, "-TERM");
    if !group_alive(pgid) {
        return true;
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if !group_alive(pgid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = send_group_signal(pgid, "-KILL");
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if !group_alive(pgid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    !group_alive(pgid)
}

#[cfg(not(unix))]
pub fn terminate_group(_pgid: u32) -> bool {
    false
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminateOutcome {
    Gone,
    IdentityChanged,
    Failed,
}

/// True only when the row records a start time and the live PID still has the
/// same command line and the same start time. Without a recorded start there
/// is no proof that the PID is the original child.
#[cfg(unix)]
fn recorded_identity_matches(row: &ProviderProcessRow) -> bool {
    let Some(expected_start) = row.process_start.as_deref() else {
        return false;
    };
    command_line(row.pid).as_deref() == Some(row.command.as_str())
        && process_start(row.pid).as_deref() == Some(expected_start)
}

/// Stops one verified child. Identity is checked again before TERM and again
/// before KILL: the original process can exit and its PID be reused during the
/// grace period, and KILL must never hit a stranger.
#[cfg(unix)]
fn terminate_verified(row: &ProviderProcessRow) -> TerminateOutcome {
    let pid = row.pid;
    if !pid_alive(pid) {
        return TerminateOutcome::Gone;
    }
    if !recorded_identity_matches(row) {
        return if pid_alive(pid) {
            TerminateOutcome::IdentityChanged
        } else {
            TerminateOutcome::Gone
        };
    }
    if !send_signal(pid, "-TERM") {
        return if pid_alive(pid) {
            TerminateOutcome::Failed
        } else {
            TerminateOutcome::Gone
        };
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return TerminateOutcome::Gone;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !recorded_identity_matches(row) {
        return if pid_alive(pid) {
            TerminateOutcome::IdentityChanged
        } else {
            TerminateOutcome::Gone
        };
    }
    let _ = send_signal(pid, "-KILL");
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return TerminateOutcome::Gone;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if pid_alive(pid) {
        TerminateOutcome::Failed
    } else {
        TerminateOutcome::Gone
    }
}

/// Kills a provider child when its Baton parent disappears. `kill_on_drop`
/// does not run when Baton is SIGKILLed, so a tiny detached shell watchdog
/// closes that orphan window. Best-effort: a missing `sh` must not block a
/// provider turn.
#[cfg(unix)]
pub fn spawn_parent_watchdog(server_pid: u32) -> Result<()> {
    spawn_watchdog_for(std::process::id(), server_pid)
}

#[cfg(not(unix))]
pub fn spawn_parent_watchdog(_server_pid: u32) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn spawn_watchdog_for(parent_pid: u32, server_pid: u32) -> Result<()> {
    let script = watchdog_script(parent_pid, server_pid);
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // Reap the watchdog when it exits normally; after a SIGKILL of Baton it
    // reparents to init and exits on its own.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(unix)]
fn watchdog_script(parent_pid: u32, server_pid: u32) -> String {
    format!(
        "while kill -0 {parent_pid} 2>/dev/null && kill -0 {server_pid} 2>/dev/null; do sleep 1; done; if kill -0 {server_pid} 2>/dev/null; then kill -TERM {server_pid} 2>/dev/null; sleep 1; kill -KILL {server_pid} 2>/dev/null; fi"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_usage_reads_rss_and_cpu_columns() {
        let usage = parse_usage("  204800   12.5\n").unwrap();
        assert_eq!(usage.rss_bytes, 204800 * 1024);
        assert_eq!(usage.cpu_percent, 12.5);
        assert!(parse_usage("").is_none());
        assert!(parse_usage("not-a-number").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn terminate_own_children_stops_a_recorded_child_and_removes_its_row() {
        let store = crate::store::BatonStore::memory().unwrap();
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let guard = ChildGuard(child);
        let pid = guard.0.id();
        let start = process_start(pid);
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: crate::types::ProviderId::Codex,
                port: None,
                command: "sleep 30",
                process_start: start.as_deref(),
                cwd: "/tmp",
                owner_pid: std::process::id(),
                owner_start: current_process_start().as_deref(),
                host_id: None,
            })
            .unwrap();
        let report = terminate_own_children(&store).unwrap();
        assert_eq!(report.reaped.len(), 1, "{report:?}");
        assert!(store.list_provider_processes().unwrap().is_empty());
        assert!(!process_identity_alive(pid, start.as_deref()));
    }

    #[cfg(unix)]
    #[test]
    fn an_exiting_process_is_not_live() {
        assert!(state_is_live("S+"));
        assert!(!state_is_live("Z"));
        assert!(!state_is_live("Z+"));
        assert!(!state_is_live("?Es"));
        assert!(!state_is_live(""));
    }

    #[test]
    fn process_identity_alive_requires_a_matching_start() {
        let (mut child, pid, _command, start) = sleeper();
        assert!(process_identity_alive(pid, Some(&start)));
        assert!(
            process_identity_alive(pid, None),
            "a live process with no recorded start stays alive"
        );
        assert!(!process_identity_alive(pid, Some("not the recorded start")));
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert!(!process_identity_alive(pid, Some(&start)));
        assert!(!process_identity_alive(pid, None));
    }

    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn sleeper() -> (ChildGuard, u32, String, String) {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleeper");
        let pid = child.id();
        let command = command_line(pid).expect("read sleeper command line");
        let start = process_start(pid).expect("read sleeper start time");
        (ChildGuard(child), pid, command, start)
    }

    #[cfg(unix)]
    #[test]
    fn recorder_skips_a_process_without_a_verified_identity() {
        let store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let recorder = ProcessRecorder::new(store.clone(), "/tmp/project");
        recorder
            .record(0, ProviderId::Codex, None, "fallback-not-from-ps")
            .unwrap();
        assert!(store
            .lock()
            .unwrap()
            .list_provider_processes()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn reaps_a_verified_orphan() {
        let store = BatonStore::memory().unwrap();
        let (mut child, pid, command, start) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::OpenCode,
                port: Some(41234),
                command: &command,
                process_start: Some(&start),
                cwd: "/tmp/project",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.reaped.len(), 1);
        assert_eq!(report.reaped[0].pid, pid);
        assert!(report.errors.is_empty());
        assert!(store.list_provider_processes().unwrap().is_empty());
        child.0.wait().expect("reaped child must exit");
    }

    #[test]
    fn reaps_a_child_whose_owner_start_was_reused() {
        let store = BatonStore::memory().unwrap();
        let (mut child, pid, command, start) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::OpenCode,
                port: None,
                command: &command,
                process_start: Some(&start),
                cwd: "/tmp/project",
                owner_pid: std::process::id(),
                owner_start: Some("an older process generation"),
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.reaped.len(), 1);
        assert!(store.list_provider_processes().unwrap().is_empty());
        child.0.wait().expect("reaped child must exit");
    }

    #[test]
    fn terminate_host_children_stops_only_the_named_generation() {
        let store = BatonStore::memory().unwrap();
        let (mut old_child, old_pid, old_command, old_start) = sleeper();
        let (mut new_child, new_pid, new_command, new_start) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid: old_pid,
                provider: ProviderId::Codex,
                port: None,
                command: &old_command,
                process_start: Some(&old_start),
                cwd: "/tmp/project",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: Some("host-old"),
            })
            .unwrap();
        store
            .record_provider_process(&ProviderProcess {
                pid: new_pid,
                provider: ProviderId::Codex,
                port: None,
                command: &new_command,
                process_start: Some(&new_start),
                cwd: "/tmp/project",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: Some("host-new"),
            })
            .unwrap();

        let report = terminate_host_children(&store, "host-old").unwrap();

        assert_eq!(report.reaped.len(), 1);
        assert_eq!(report.reaped[0].pid, old_pid);
        old_child.0.wait().expect("old child must exit");
        assert!(new_child.0.try_wait().unwrap().is_none());
        let rows = store.list_provider_processes().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host_id.as_deref(), Some("host-new"));
    }

    #[test]
    fn leaves_a_live_owners_process_alone() {
        let store = BatonStore::memory().unwrap();
        let (mut child, pid, command, start) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::OpenCode,
                port: None,
                command: &command,
                process_start: Some(&start),
                cwd: "/tmp/project",
                owner_pid: std::process::id(),
                owner_start: process_start(std::process::id()).as_deref(),
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.live_owners, 1);
        assert!(report.reaped.is_empty());
        assert_eq!(store.list_provider_processes().unwrap().len(), 1);
        assert!(child.0.try_wait().unwrap().is_none());
    }

    #[test]
    fn does_not_kill_a_reused_pid_with_a_different_command() {
        let store = BatonStore::memory().unwrap();
        let (mut child, pid, _, start) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::OpenCode,
                port: None,
                command: "definitely-not-this-process",
                process_start: Some(&start),
                cwd: "/tmp/project",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.identity_mismatches.len(), 1);
        assert!(report.reaped.is_empty());
        assert!(store.list_provider_processes().unwrap().is_empty());
        assert!(child.0.try_wait().unwrap().is_none());
    }

    #[test]
    fn current_process_start_is_stable_across_calls() {
        let start = current_process_start();
        assert!(start.is_some());
        assert_eq!(current_process_start(), start);
    }

    #[cfg(unix)]
    #[test]
    fn combined_ps_line_keeps_a_full_command_and_start() {
        let identity = parse_identity_line(
            "Mon Nov  3 09:08:07 2026     /usr/local/bin/codex app-server --flag\n",
        )
        .expect("parse an identity line");
        assert_eq!(identity.start.as_deref(), Some("Mon Nov  3 09:08:07 2026"));
        assert_eq!(
            identity.command.as_deref(),
            Some("/usr/local/bin/codex app-server --flag")
        );
    }

    #[test]
    fn process_identities_read_two_processes_in_one_query() {
        let (mut child, pid, command, start) = sleeper();
        let owner_pid = std::process::id();
        let identities = identities(&[pid, owner_pid]);
        assert_eq!(
            identities
                .get(&pid)
                .and_then(|identity| identity.command.as_deref()),
            Some(command.as_str())
        );
        assert_eq!(
            identities
                .get(&pid)
                .and_then(|identity| identity.start.as_deref()),
            Some(start.as_str())
        );
        assert!(identities
            .get(&owner_pid)
            .and_then(|identity| identity.start.as_deref())
            .is_some());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
    }

    #[test]
    fn probe_does_not_claim_a_missing_start_matches() {
        let (mut child, pid, command, _) = sleeper();
        let row = ProviderProcessRow {
            pid,
            provider: ProviderId::Codex,
            port: None,
            command,
            process_start: None,
            cwd: "/tmp/project".to_string(),
            owner_pid: u32::MAX,
            owner_start: None,
            host_id: None,
            started_at: String::new(),
        };

        // The command line is read with one process-table query. A loaded host
        // can miss it for a moment; the row is kept, not killed, so wait for
        // the stable observation instead of asserting on one query.
        let mut state = probe(&row);
        for _ in 0..100 {
            if state.command_matches {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            state = probe(&row);
        }

        assert!(state.alive);
        assert!(state.process_start.is_some());
        assert!(state.command_matches);
        assert!(
            !state.start_matches,
            "a missing start is not an identity match"
        );
        let _ = child.0.try_wait();
    }

    #[test]
    fn keeps_a_row_with_no_recorded_start_instead_of_killing_it() {
        let store = BatonStore::memory().unwrap();
        let (mut child, pid, command, _) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::Codex,
                port: None,
                command: &command,
                process_start: None,
                cwd: "/tmp/project",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.unverifiable, 1);
        assert!(report.reaped.is_empty());
        assert!(report.errors.is_empty());
        assert_eq!(
            store.list_provider_processes().unwrap().len(),
            1,
            "an unverifiable row is kept for a human, not silently dropped"
        );
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "a row without a recorded start must never be signaled"
        );
    }

    #[test]
    fn does_not_kill_a_reused_pid_with_a_different_start_time() {
        let store = BatonStore::memory().unwrap();
        let (mut child, pid, command, _) = sleeper();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::Codex,
                port: None,
                command: &command,
                process_start: Some("not the real start time"),
                cwd: "/tmp/project",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.identity_mismatches.len(), 1);
        assert!(report.errors.is_empty());
        assert!(store.list_provider_processes().unwrap().is_empty());
        assert!(child.0.try_wait().unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn watchdog_kills_the_server_when_the_parent_is_gone() {
        use std::time::{Duration, Instant};

        let mut parent = std::process::Command::new("true").spawn().unwrap();
        let parent_pid = parent.id();
        parent.wait().unwrap();
        let mut server = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let server_pid = server.id();
        spawn_watchdog_for(parent_pid, server_pid).unwrap();

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = server.try_wait().unwrap() {
                assert!(!status.success(), "the watchdog terminates the server");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "watchdog did not kill the server"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[cfg(unix)]
    #[test]
    fn terminates_a_shell_group_quickly_and_ignores_its_zombie_leader() {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        use std::time::Instant;

        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & wait"])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pgid = child.id();
        std::thread::sleep(Duration::from_millis(100));

        let started = Instant::now();
        let terminated = terminate_group(pgid);
        let elapsed = started.elapsed();
        let status = child.wait().unwrap();

        assert!(terminated, "the process group is gone");
        assert!(!status.success(), "the leader was terminated");
        assert!(
            elapsed < Duration::from_secs(2),
            "group termination waited on a zombie for {elapsed:?}"
        );
    }

    #[test]
    fn removes_a_row_whose_process_already_exited() {
        let store = BatonStore::memory().unwrap();
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        store
            .record_provider_process(&ProviderProcess {
                pid,
                provider: ProviderId::OpenCode,
                port: None,
                command: "true",
                process_start: None,
                cwd: "/tmp",
                owner_pid: u32::MAX,
                owner_start: None,
                host_id: None,
            })
            .unwrap();

        let report = reap_orphans(&store).unwrap();

        assert_eq!(report.already_gone, 1);
        assert!(store.list_provider_processes().unwrap().is_empty());
    }
}
