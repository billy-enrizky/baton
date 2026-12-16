//! Holds an operating-system idle-sleep inhibitor while a turn runs.
//!
//! A long agent turn should not be suspended because the machine went to
//! sleep. macOS and Linux start one platform process; Windows sets a thread
//! execution state on a dedicated thread. The guard stops exactly what it
//! started on drop, so a failed or cancelled turn never leaves it behind.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a stopped inhibitor gets to exit before it is killed. A saturated
/// CI runner can deschedule the inhibitor's signal handler for longer than
/// half a second, so the grace allows two.
const STOP_GRACE: Duration = Duration::from_secs(2);

pub struct KeepAwake {
    child: Option<Child>,
    #[cfg(target_os = "windows")]
    power: Option<windows_power::Hold>,
}

impl KeepAwake {
    /// Starts the platform inhibitor. `BATON_KEEP_AWAKE_COMMAND` overrides
    /// the executable; an empty value disables the guard.
    pub fn acquire() -> Self {
        let override_command = std::env::var("BATON_KEEP_AWAKE_COMMAND").ok();
        // Unit tests exercise the state transitions, not a real platform
        // inhibitor. The probe runs the built binary and uses the override.
        #[cfg(test)]
        if override_command.is_none() {
            return Self::with_command(Some(""));
        }
        Self::with_command(override_command.as_deref())
    }

    fn with_command(override_command: Option<&str>) -> Self {
        let mut keep = Self {
            child: None,
            #[cfg(target_os = "windows")]
            power: None,
        };
        match override_command.map(str::trim) {
            Some("") => return keep,
            Some(command) => {
                keep.child = spawn_inhibitor(Command::new(command));
                return keep;
            }
            None => {}
        }
        #[cfg(target_os = "windows")]
        {
            keep.power = windows_power::Hold::start();
        }
        #[cfg(not(target_os = "windows"))]
        {
            keep.child = platform_inhibitor().and_then(spawn_inhibitor);
        }
        keep
    }

    pub fn is_held(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.child.is_some() || self.power.is_some()
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.child.is_some()
        }
    }
}

fn spawn_inhibitor(mut command: Command) -> Option<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

#[cfg(not(target_os = "windows"))]
fn platform_inhibitor() -> Option<Command> {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("caffeinate");
        command.arg("-i");
        Some(command)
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
        #[cfg(target_os = "windows")]
        if let Some(mut power) = self.power.take() {
            power.stop();
        }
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

#[cfg(target_os = "windows")]
mod windows_power {
    use std::sync::mpsc::Sender;
    use std::thread::JoinHandle;
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
    };

    /// The execution state belongs to one thread, so a dedicated thread sets
    /// it, waits for the stop signal, and clears it before it exits.
    pub struct Hold {
        stop: Sender<()>,
        thread: Option<JoinHandle<()>>,
    }

    impl Hold {
        pub fn start() -> Option<Self> {
            let (stop, wait) = std::sync::mpsc::channel();
            let (ready, started) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                let held =
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } != 0;
                let _ = ready.send(held);
                if held {
                    let _ = wait.recv();
                    unsafe {
                        SetThreadExecutionState(ES_CONTINUOUS);
                    }
                }
            });
            match started.recv() {
                Ok(true) => Some(Self {
                    stop,
                    thread: Some(thread),
                }),
                _ => {
                    let _ = thread.join();
                    None
                }
            }
        }

        pub fn stop(&mut self) {
            let _ = self.stop.send(());
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    fn fake_inhibitor(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let log = dir.join("guard.log");
        let script = dir.join("inhibitor.sh");
        // The trap is armed before `start` is announced: the test may send
        // SIGTERM the moment it sees `start`, and a shell descheduled between
        // the echo and the trap would die ungracefully and never log `stop`.
        crate::test_support::write_executable(
            &script,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = baton-readiness-probe ]; then exit 0; fi\ntrap 'echo stop >> \"{}\"; exit 0' TERM\necho start >> '{}'\nwhile :; do sleep 0.05; done\n",
                log.display(),
                log.display()
            ),
        );
        (script, log)
    }

    fn wait_for(path: &std::path::Path, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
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
