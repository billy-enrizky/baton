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
    #[cfg(unix)]
    {
        crate::serve::socket_path(home)
    }
    #[cfg(not(unix))]
    {
        home.join("serve.sock")
    }
}

pub fn status(home: &Path) -> Result<HostStatus> {
    let database = database_path(home);
    if !database.exists() {
        return Ok(HostStatus::stopped(home));
    }
    let store = BatonStore::open_read_only(&database)?;
    let Some(claim) = store.get_host_claim()? else {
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
            if state.running && state.pid == Some(pid) {
                if std::os::unix::net::UnixStream::connect(&state.socket).is_ok() {
                    return Ok(state);
                }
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

#[cfg(not(unix))]
pub fn start(home: &Path) -> Result<HostStatus> {
    let _ = home;
    anyhow::bail!("host start is available on macOS and Linux; use baton serve --stdio on Windows")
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
                    "host pid {pid} stopped but left socket {}; remove it before starting a new host",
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

#[cfg(not(unix))]
pub fn stop(home: &Path) -> Result<HostStatus> {
    let _ = home;
    anyhow::bail!("host stop is available on macOS and Linux; use Ctrl-C on the host terminal")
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
