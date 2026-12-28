//! Detached host lifecycle. The host owns the store, binds the local socket,
//! and fires schedules; these commands start it without a terminal, report
//! the verified owner, and stop only that process.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::store::BatonStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostStatus {
    pub running: bool,
    pub stale: bool,
    pub pid: Option<u32>,
    pub process_start: Option<String>,
    pub socket: PathBuf,
    pub log: PathBuf,
}

impl HostStatus {
    fn stopped(home: &Path) -> Self {
        Self {
            running: false,
            stale: false,
            pid: None,
            process_start: None,
            socket: socket_path(home),
            log: log_path(home),
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "schema_version": 1,
            "running": self.running,
            "stale": self.stale,
            "pid": self.pid,
            "process_start": self.process_start,
            "socket": self.socket.display().to_string(),
            "log": self.log.display().to_string(),
        })
    }

    pub fn line(&self) -> String {
        match (self.running, self.pid) {
            (true, Some(pid)) => format!(
                "host running pid {pid} start {} socket {} log {}",
                self.process_start.as_deref().unwrap_or("unknown"),
                self.socket.display(),
                self.log.display()
            ),
            (false, Some(pid)) if self.stale => format!(
                "host stale pid {pid} start {}; start a new host",
                self.process_start.as_deref().unwrap_or("unknown")
            ),
            _ => "host not running".to_string(),
        }
    }
}

fn database_path(home: &Path) -> PathBuf {
    home.join("baton.sqlite")
}

fn log_path(home: &Path) -> PathBuf {
    home.join("serve.log")
}

fn socket_path(home: &Path) -> PathBuf {
    crate::serve::socket_path(home)
}

pub fn status(home: &Path) -> Result<HostStatus> {
    let database = database_path(home);
    if !database.exists() {
        return Ok(HostStatus::stopped(home));
    }
    // A host started by another Baton release still names its process in the
    // store. Read the claim without the schema gate so a newer client can
    // stop that host and let its own build migrate the store.
    let Some(claim) = BatonStore::read_host_claim_any_schema(&database)? else {
        return Ok(HostStatus::stopped(home));
    };
    let alive = crate::process::process_identity_alive(claim.pid, Some(&claim.process_start));
    Ok(HostStatus {
        running: alive,
        stale: !alive,
        pid: Some(claim.pid),
        process_start: Some(claim.process_start),
        socket: socket_path(home),
        log: log_path(home),
    })
}

#[cfg(unix)]
pub fn start(home: &Path) -> Result<HostStatus> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;

    let current = status(home)?;
    if current.running {
        anyhow::bail!(
            "a host is already running with pid {}",
            current.pid.unwrap_or_default()
        );
    }
    std::fs::create_dir_all(home).with_context(|| format!("create {}", home.display()))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(log_path(home))
        .context("open the host log")?;
    log.set_permissions(std::fs::Permissions::from_mode(0o600))
        .context("make the host log private")?;
    let log_err = log.try_clone().context("clone the host log")?;
    let executable = std::env::current_exe().context("find the baton executable")?;
    let mut command = std::process::Command::new(executable);
    command
        .arg("serve")
        .env("BATON_HOME", home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(log_err));
    // Detach from the controlling terminal so the host outlives this command.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().context("start the host process")?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(exit) = child.try_wait()? {
            anyhow::bail!(
                "host process exited with {exit}: {}",
                log_tail(&log_path(home))
            );
        }
        // A transient store-busy error while the host claims the store is
        // not a failure: keep polling until the deadline.
        if let Ok(state) = status(home) {
            if state.running
                && state.pid == Some(pid)
                && std::os::unix::net::UnixStream::connect(&state.socket).is_ok()
            {
                return Ok(state);
            }
        }
        if Instant::now() >= deadline {
            // The pid was captured at spawn and its identity is in the claim;
            // stop only that process, never a name or pattern.
            let _ = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            anyhow::bail!(
                "host did not become ready within 10s; see {}",
                log_path(home).display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
pub fn start(home: &Path) -> Result<HostStatus> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let current = status(home)?;
    if current.running {
        anyhow::bail!(
            "a host is already running with pid {}",
            current.pid.unwrap_or_default()
        );
    }
    std::fs::create_dir_all(home).with_context(|| format!("create {}", home.display()))?;
    let log_path = log_path(home);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .context("open the host log")?;
    let log_err = log.try_clone().context("clone the host log")?;
    let executable = std::env::current_exe().context("find the baton executable")?;
    let pipe = socket_path(home);
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .arg("--socket")
        .arg(&pipe)
        .env("BATON_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    let mut child = command.spawn().context("start the host process")?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(exit) = child.try_wait()? {
            anyhow::bail!(
                "host process exited with {exit}: {}",
                log_tail(&log_path)
            );
        }
        if let Ok(state) = status(home) {
            if state.running
                && state.pid == Some(pid)
                && std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&state.socket)
                    .is_ok()
            {
                return Ok(state);
            }
        }
        if Instant::now() >= deadline {
            // The pid was captured at spawn; never look a host up by name.
            let _ = terminate_pid(pid);
            anyhow::bail!(
                "host did not become ready within 10s; see {}",
                log_path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(any(unix, windows)))]
pub fn start(_home: &Path) -> Result<HostStatus> {
    anyhow::bail!("host start is not supported on this platform")
}

#[cfg(windows)]
fn terminate_pid(pid: u32) -> Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_TERMINATE,
    };
    if pid == 0 {
        anyhow::bail!("cannot stop pid 0");
    }
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("open host pid {pid}"));
    }
    let stopped = unsafe { TerminateProcess(handle, 1) };
    let error = (stopped == 0).then(std::io::Error::last_os_error);
    unsafe { CloseHandle(handle) };
    if let Some(error) = error {
        return Err(error).with_context(|| format!("stop host pid {pid}"));
    }
    Ok(())
}

#[cfg(unix)]
pub fn stop(home: &Path) -> Result<HostStatus> {
    let state = status(home)?;
    let Some(pid) = state.pid else {
        return Ok(state);
    };
    let start = state.process_start.clone();
    if !crate::process::process_identity_alive(pid, start.as_deref()) {
        anyhow::bail!("host pid {pid} is not live; its claim is stale; start a new host instead");
    }
    let result = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    if result != 0 {
        anyhow::bail!(
            "cannot signal host pid {pid}: {}",
            std::io::Error::last_os_error()
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current = status(home)?;
        if !current.running {
            if !current.socket.exists() {
                return Ok(current);
            }
            if Instant::now() >= deadline {
                anyhow::bail!(
                    "host pid {pid} stopped but left socket {}; a new host start will replace it",
                    current.socket.display()
                );
            }
        } else if Instant::now() >= deadline {
            anyhow::bail!(
                "host pid {pid} did not stop within 10s; see {}",
                state.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
pub fn stop(home: &Path) -> Result<HostStatus> {
    let state = status(home)?;
    let Some(pid) = state.pid else {
        return Ok(state);
    };
    if !crate::process::process_identity_alive(pid, state.process_start.as_deref()) {
        anyhow::bail!("host pid {pid} is not live; its claim is stale; start a new host instead");
    }
    terminate_pid(pid)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current = status(home)?;
        if !current.running {
            return Ok(current);
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "host pid {pid} did not stop within 10s; see {}",
                state.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(any(unix, windows)))]
pub fn stop(_home: &Path) -> Result<HostStatus> {
    anyhow::bail!("host stop is not supported on this platform")
}

fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines = text.lines().rev().take(5).collect::<Vec<_>>();
    lines
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_a_live_claim_from_an_older_store() {
        let home = tempfile::tempdir().unwrap();
        let database = database_path(home.path());
        drop(BatonStore::open(&database).unwrap());
        let pid = std::process::id();
        let start = crate::process::process_start(pid).expect("current process start time");
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute(
            "INSERT INTO host_claim (singleton, host_id, kind, installation_id, pid, process_start, claimed_at, heartbeat_at) VALUES (1, 'old-host', 'serve', 'installation', ?, ?, ?, ?)",
            rusqlite::params![pid, start, "now", "now"],
        )
        .unwrap();
        db.pragma_update(None, "user_version", crate::store::SCHEMA_VERSION - 1)
            .unwrap();
        drop(db);

        let status = status(home.path()).expect("status reads the claim on an older schema");
        assert!(status.running, "{status:?}");
        assert!(!status.stale, "{status:?}");
        assert_eq!(status.pid, Some(pid));
    }
}
