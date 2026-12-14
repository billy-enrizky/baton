//! Holds an operating-system idle-sleep inhibitor while a turn runs.
//!
//! A long agent turn should not be suspended because the machine went to
//! sleep. The guard starts one platform process and stops exactly that child
//! on drop, so a failed or cancelled turn never leaves it behind.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a stopped inhibitor gets to exit before it is killed.
const STOP_GRACE: Duration = Duration::from_millis(500);

pub struct KeepAwake {
    child: Option<Child>,
}

impl KeepAwake {
    /// Starts the platform inhibitor. `BATON_KEEP_AWAKE_COMMAND` overrides
    /// the executable; an empty value disables the guard.
    pub fn acquire() -> Self {
        let override_command = std::env::var("BATON_KEEP_AWAKE_COMMAND").ok();
        Self::with_command(override_command.as_deref())
    }

    fn with_command(override_command: Option<&str>) -> Self {
        let Some(mut command) = inhibitor_command(override_command) else {
            return Self { child: None };
        };
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        Self { child }
    }

    pub fn is_held(&self) -> bool {
        self.child.is_some()
    }
}

fn inhibitor_command(override_command: Option<&str>) -> Option<Command> {
    match override_command.map(str::trim) {
        Some("") => return None,
        Some(command) => return Some(Command::new(command)),
        None => {}
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("caffeinate");
        command.arg("-i");
        return Some(command);
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = Command::new("systemd-inhibit");
        command.args([
            "--what=idle",
            "--who=Baton",
            "--why=Agent turn",
            "sleep",
            "infinity",
        ]);
        return Some(command);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        #[cfg(unix)]
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
        }
        let deadline = Instant::now() + STOP_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fake_inhibitor(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let log = dir.join("guard.log");
        let script = dir.join("inhibitor.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho start >> '{}'\ntrap 'echo stop >> \"{}\"; exit 0' TERM\nwhile :; do sleep 0.05; done\n",
                log.display(),
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, log)
    }

    fn wait_for(path: &std::path::Path, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if std::fs::read_to_string(path)
                .map(|text| text.contains(needle))
                .unwrap_or(false)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{} never contained {needle}", path.display());
    }

    #[test]
    fn a_guard_holds_the_inhibitor_until_drop() {
        let dir = tempfile::tempdir().unwrap();
        let (script, log) = fake_inhibitor(dir.path());
        let guard = KeepAwake::with_command(Some(script.to_str().unwrap()));
        assert!(guard.is_held());
        wait_for(&log, "start");
        let pid = guard.child.as_ref().unwrap().id();

        drop(guard);

        wait_for(&log, "stop");
        assert_eq!(
            unsafe { libc::kill(pid as libc::pid_t, 0) },
            -1,
            "the inhibitor process is gone"
        );
    }

    #[test]
    fn an_empty_override_disables_the_guard() {
        let guard = KeepAwake::with_command(Some(""));
        assert!(!guard.is_held());
    }
}
