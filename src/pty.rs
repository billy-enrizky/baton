//! One shared PTY for terminal surfaces. A session owns one child process on a
//! pseudo terminal, drains its output into a bounded scrollback, and answers
//! the three operations a surface needs: write, resize, and snapshot.

use anyhow::{bail, Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize, SlavePty};
use std::collections::VecDeque;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::io::RawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tokio::sync::Notify;

/// Newest bytes kept for a session. Older output is dropped and the snapshot
/// reports that it happened, so a chatty command cannot grow without bound.
pub const PTY_SCROLLBACK_BYTES: usize = 1024 * 1024;

const READ_CHUNK: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtySnapshot {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub finished: bool,
}

impl PtySnapshot {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyExit {
    pub code: i32,
    pub signal: Option<String>,
}

impl PtyExit {
    pub fn success(&self) -> bool {
        self.signal.is_none() && self.code == 0
    }
}

fn pty_exit(status: portable_pty::ExitStatus) -> PtyExit {
    PtyExit {
        code: status.exit_code() as i32,
        signal: status.signal().map(str::to_string),
    }
}

struct ChildState {
    process: Box<dyn Child + Send + Sync>,
    exit: Option<PtyExit>,
}

fn child_exited(child: &Arc<Mutex<ChildState>>) -> bool {
    let mut guard = child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.exit.is_some() {
        return true;
    }
    match guard.process.try_wait() {
        Ok(Some(status)) => {
            guard.exit = Some(pty_exit(status));
            true
        }
        Ok(None) | Err(_) => false,
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Readiness {
    Ready,
    Timeout,
    Closed,
}

#[cfg(unix)]
fn wait_readable(fd: RawFd, timeout_ms: i32) -> Readiness {
    let mut descriptor = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let ready = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
        if ready > 0 {
            if descriptor.revents & libc::POLLNVAL != 0 {
                return Readiness::Closed;
            }
            if descriptor.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                return Readiness::Ready;
            }
            return Readiness::Timeout;
        }
        if ready == 0 {
            return Readiness::Timeout;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return Readiness::Closed;
        }
    }
}

#[cfg(unix)]
fn read_loop(
    mut reader: Box<dyn Read + Send>,
    master_fd: Option<RawFd>,
    slave: Box<dyn SlavePty + Send>,
    child: Arc<Mutex<ChildState>>,
    sink: Arc<Mutex<Buffer>>,
    signal: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
) {
    let mut chunk = [0u8; READ_CHUNK];
    let mut slave = match master_fd {
        Some(_) => Some(slave),
        None => {
            drop(slave);
            None
        }
    };
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let readiness = match master_fd {
            Some(fd) => wait_readable(fd, 50),
            None => Readiness::Ready,
        };
        match readiness {
            Readiness::Closed => break,
            Readiness::Ready => match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    sink.lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(&chunk[..read]);
                    signal.notify_one();
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            },
            Readiness::Timeout => {}
        }
        if slave.is_some() && child_exited(&child) {
            loop {
                let ready = master_fd
                    .map(|fd| wait_readable(fd, 0) == Readiness::Ready)
                    .unwrap_or(false);
                if !ready {
                    break;
                }
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        sink.lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(&chunk[..read]);
                        signal.notify_one();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            drop(slave.take());
        }
    }
    sink.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .finished = true;
    signal.notify_one();
}

#[cfg(not(unix))]
fn read_loop(
    mut reader: Box<dyn Read + Send>,
    slave: Box<dyn SlavePty + Send>,
    sink: Arc<Mutex<Buffer>>,
    signal: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
) {
    drop(slave);
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                sink.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(&chunk[..read]);
                signal.notify_one();
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    sink.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .finished = true;
    signal.notify_one();
}

struct Buffer {
    bytes: VecDeque<u8>,
    pending: Vec<u8>,
    truncated: bool,
    pending_truncated: bool,
    finished: bool,
}

impl Buffer {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend(chunk.iter().copied());
        while self.bytes.len() > PTY_SCROLLBACK_BYTES {
            self.bytes.pop_front();
            self.truncated = true;
        }
        // A consumer that pumps every frame never reaches the cap; a stalled
        // one loses the oldest bytes and is told so, so it can reset.
        self.pending.extend_from_slice(chunk);
        if self.pending.len() > PTY_SCROLLBACK_BYTES {
            let excess = self.pending.len() - PTY_SCROLLBACK_BYTES;
            self.pending.drain(..excess);
            self.pending_truncated = true;
        }
    }
}

pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Arc<Mutex<ChildState>>,
    buffer: Arc<Mutex<Buffer>>,
    notify: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl PtySession {
    pub fn open(
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        cols: u16,
        rows: u16,
        pixels: (u16, u16),
    ) -> Result<Self> {
        if program.trim().is_empty() {
            bail!("pty program cannot be empty");
        }
        if cols == 0 || rows == 0 {
            bail!("pty size must be at least 1x1");
        }
        let pty_system = native_pty_system();
        let size = PtySize {
            rows,
            cols,
            pixel_width: pixels.0,
            pixel_height: pixels.1,
        };
        // A parallel test suite or a burst of panes can exhaust the pty pool
        // for a moment; the kernel then answers ENXIO. Retry that open a few
        // times before reporting, which costs nothing when the first try wins.
        let mut opened = None;
        for attempt in 0..4 {
            match pty_system.openpty(size) {
                Ok(pair) => {
                    opened = Some(pair);
                    break;
                }
                Err(_) if attempt < 3 => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => return Err(anyhow::anyhow!("cannot open pty: {error}")),
            }
        }
        let pair = opened.expect("openpty loop returns a pair or an error");
        let master = pair.master;
        let slave = pair.slave;
        // macOS discards unread master output when the last slave closes, so
        // the reader holds this slave until the child exits and the buffered
        // output is drained. That keeps a fast exit such as `echo` from losing
        // its output when the reader thread has not run yet.
        let reader = master
            .try_clone_reader()
            .map_err(|error| anyhow::anyhow!("cannot read pty output: {error}"))?;
        let writer = master
            .take_writer()
            .map_err(|error| anyhow::anyhow!("cannot write to the pty: {error}"))?;
        let buffer = Arc::new(Mutex::new(Buffer {
            bytes: VecDeque::new(),
            pending: Vec::new(),
            truncated: false,
            pending_truncated: false,
            finished: false,
        }));
        let notify = Arc::new(Notify::new());
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.cwd(cwd);
        for (key, value) in env {
            command.env(key, value);
        }
        let process = slave
            .spawn_command(command)
            .map_err(|error| anyhow::anyhow!("cannot start {program} on a pty: {error}"))?;
        let child = Arc::new(Mutex::new(ChildState {
            process,
            exit: None,
        }));
        let reader_child = Arc::clone(&child);
        let sink = Arc::clone(&buffer);
        let signal = Arc::clone(&notify);
        let reader_shutdown = Arc::clone(&shutdown);
        #[cfg(unix)]
        let master_fd = master.as_raw_fd();
        let handle = std::thread::spawn(move || {
            #[cfg(unix)]
            read_loop(
                reader,
                master_fd,
                slave,
                reader_child,
                sink,
                signal,
                reader_shutdown,
            );
            #[cfg(not(unix))]
            read_loop(reader, slave, sink, signal, reader_shutdown);
        });
        Ok(Self {
            master,
            writer,
            child,
            buffer,
            notify,
            shutdown,
            reader: Some(handle),
        })
    }

    /// Wakes a waiter when the reader buffers output or the child closes.
    pub fn output_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        self.writer
            .write_all(data)
            .context("cannot write to the pty")?;
        self.writer.flush().context("cannot flush the pty")
    }

    pub fn resize(&self, cols: u16, rows: u16, pixels: (u16, u16)) -> Result<()> {
        if cols == 0 || rows == 0 {
            bail!("pty size must be at least 1x1");
        }
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: pixels.0,
                pixel_height: pixels.1,
            })
            .map_err(|error| anyhow::anyhow!("cannot resize the pty: {error}"))
    }

    pub fn snapshot(&self) -> PtySnapshot {
        let guard = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        PtySnapshot {
            bytes: guard.bytes.iter().copied().collect(),
            truncated: guard.truncated,
            finished: guard.finished,
        }
    }

    /// Drains output a consumer has not seen yet. The second value reports that
    /// the pending window overflowed, which means the consumer fell behind and
    /// must discard its view rather than render a gap.
    pub fn take_output(&mut self) -> (Vec<u8>, bool) {
        let mut guard = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let bytes = std::mem::take(&mut guard.pending);
        let truncated = std::mem::replace(&mut guard.pending_truncated, false);
        (bytes, truncated)
    }

    /// Returns the newest scrollback once and clears the pending window under
    /// one lock, so a reconnecting surface cannot lose output that arrives
    /// between the history read and the pending drain.
    pub fn attach(&mut self, limit: usize) -> PtySnapshot {
        let mut guard = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let start = guard.bytes.len().saturating_sub(limit);
        let bytes = guard.bytes.iter().skip(start).copied().collect();
        let truncated = guard.truncated || start > 0;
        guard.pending.clear();
        guard.pending_truncated = false;
        PtySnapshot {
            bytes,
            truncated,
            finished: guard.finished,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .finished
    }

    /// Drains at most `limit` bytes. The second value is true when more output
    /// remains or the pending window overflowed, so the caller can poll again
    /// instead of treating the chunk as a complete screen.
    pub fn take_output_limited(&mut self, limit: usize) -> (Vec<u8>, bool) {
        let mut guard = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let take = guard.pending.len().min(limit);
        let bytes: Vec<u8> = guard.pending.drain(..take).collect();
        let more = !guard.pending.is_empty();
        let truncated = std::mem::replace(&mut guard.pending_truncated, false) || more;
        (bytes, truncated)
    }

    pub fn try_wait(&mut self) -> Result<Option<PtyExit>> {
        let mut child = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(exit) = &child.exit {
            return Ok(Some(exit.clone()));
        }
        match child.process.try_wait() {
            Ok(Some(status)) => {
                let exit = pty_exit(status);
                child.exit = Some(exit.clone());
                Ok(Some(exit))
            }
            Ok(None) => Ok(None),
            Err(error) => Err(error).context("cannot poll the pty child"),
        }
    }

    pub fn kill(&mut self) -> Result<()> {
        self.child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .process
            .kill()
            .map_err(|error| anyhow::anyhow!("cannot stop the pty child: {error}"))
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        // Stop the child first, then tell the reader to release the slave so
        // the join below cannot wait on a live child or a pinned slave.
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .process
            .kill();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec!["-c".to_string(), script.to_string()],
        )
    }

    fn open(program: &str, args: &[String]) -> PtySession {
        PtySession::open(
            program,
            args,
            Path::new("/tmp"),
            &[("TERM".to_string(), "xterm-256color".to_string())],
            80,
            24,
            (0, 0),
        )
        .unwrap()
    }

    fn wait_for(session: &PtySession, needle: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if session.snapshot().text().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn wait_finished(session: &PtySession) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if session.snapshot().finished {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn wait_exit(session: &mut PtySession) -> PtyExit {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(exit) = session.try_wait().unwrap() {
                return exit;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the child never reported an exit status");
    }

    #[test]
    fn a_pty_notifies_when_output_arrives() {
        let (program, args) = sh("printf notify-pty");
        let session = open(&program, &args);
        let notify = session.output_notify();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), notify.notified())
                .await
                .expect("no output notification");
        });
        assert!(session.snapshot().text().contains("notify-pty"));
    }

    #[test]
    fn a_pty_runs_a_command_and_reports_its_output_and_exit_code() {
        let (program, args) = sh("printf hello-pty");
        let mut session = open(&program, &args);

        assert!(wait_finished(&session), "{:?}", session.snapshot());
        let snapshot = session.snapshot();
        assert!(snapshot.text().contains("hello-pty"), "{snapshot:?}");
        assert!(!snapshot.truncated);
        let exit = wait_exit(&mut session);
        assert_eq!(exit.code, 0);
        assert!(exit.success());
    }

    #[test]
    fn a_fast_exiting_child_keeps_output_larger_than_one_read() {
        let (program, args) = sh("head -c 20000 /dev/zero | tr '\\0' 'y'");
        let session = open(&program, &args);

        assert!(wait_finished(&session), "{:?}", session.snapshot());
        let snapshot = session.snapshot();
        assert_eq!(snapshot.bytes.len(), 20000);
        assert!(snapshot.bytes.iter().all(|byte| *byte == b'y'));
    }

    #[test]
    fn a_pty_echoes_written_bytes() {
        let mut session = open("/bin/cat", &[]);
        session.write(b"ping-pty\n").unwrap();

        assert!(wait_for(&session, "ping-pty"), "{:?}", session.snapshot());
        session.kill().unwrap();
    }

    #[test]
    fn a_pty_bounds_its_scrollback_and_reports_truncation() {
        let (program, args) = sh("head -c 2097152 /dev/zero | tr '\\0' 'x'");
        let mut session = open(&program, &args);

        assert!(wait_finished(&session), "output did not finish");
        let snapshot = session.snapshot();
        assert!(snapshot.truncated, "scrollback did not report truncation");
        assert_eq!(snapshot.bytes.len(), PTY_SCROLLBACK_BYTES);
        assert!(snapshot.bytes.iter().all(|byte| *byte == b'x'));
        let exit = wait_exit(&mut session);
        assert!(exit.success(), "{exit:?}");
    }

    #[test]
    fn a_pty_resizes_and_keeps_working() {
        let mut session = open("/bin/cat", &[]);
        session.resize(120, 40, (0, 0)).unwrap();
        session.write(b"after-resize\n").unwrap();

        assert!(
            wait_for(&session, "after-resize"),
            "{:?}",
            session.snapshot()
        );
        session.kill().unwrap();
    }

    #[test]
    fn a_pty_kills_a_long_running_command() {
        let (program, args) = sh("sleep 30");
        let mut session = open(&program, &args);
        session.kill().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exit = None;
        while Instant::now() < deadline {
            if let Some(status) = session.try_wait().unwrap() {
                exit = Some(status);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(exit.is_some(), "the killed child never reported an exit");
        assert!(wait_finished(&session));
    }

    #[test]
    fn a_pty_hands_each_byte_to_one_consumer_once() {
        let (program, args) = sh("printf drained");
        let mut session = open(&program, &args);
        assert!(wait_finished(&session), "output did not finish");

        let (first, truncated) = session.take_output();
        assert!(!truncated);
        assert!(String::from_utf8_lossy(&first).contains("drained"));
        let (second, _) = session.take_output();
        assert!(second.is_empty(), "output was handed out twice");
    }

    #[test]
    fn a_pty_refuses_an_empty_program_and_a_zero_size() {
        let empty = PtySession::open("", &[], Path::new("/tmp"), &[], 80, 24, (0, 0));
        assert!(empty.is_err());
        let zero = PtySession::open("/bin/cat", &[], Path::new("/tmp"), &[], 0, 24, (0, 0));
        assert!(zero.is_err());
    }

    // macOS discards unread pty output when the last slave closes, so the
    // old reader-after-spawn ordering loses fast exits there. Re-run this
    // stress test on macOS; Linux keeps the output buffered until read.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_fast_exiting_child_keeps_its_output_under_load() {
        let deadline = Instant::now() + Duration::from_secs(5);
        let spinners: Vec<_> = (0..24)
            .map(|_| {
                std::thread::spawn(move || {
                    let mut scratch = 0u64;
                    while Instant::now() < deadline {
                        scratch = scratch.wrapping_mul(6364136223846793005).wrapping_add(1);
                    }
                    scratch
                })
            })
            .collect();
        let workers: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(move || {
                    let args = vec!["copy-me".to_string()];
                    let mut attempts = 0usize;
                    let mut missed = 0usize;
                    while Instant::now() < deadline {
                        let session = PtySession::open(
                            "/bin/echo",
                            &args,
                            Path::new("/tmp"),
                            &[],
                            80,
                            24,
                            (0, 0),
                        )
                        .unwrap();
                        attempts += 1;
                        let wait = Instant::now() + Duration::from_secs(2);
                        let mut saw = false;
                        while Instant::now() < wait {
                            let snapshot = session.snapshot();
                            if snapshot.text().contains("copy-me") {
                                saw = true;
                                break;
                            }
                            if snapshot.finished {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        if !saw {
                            missed += 1;
                        }
                    }
                    (attempts, missed)
                })
            })
            .collect();
        let mut attempts = 0usize;
        let mut missed = 0usize;
        for handle in workers {
            let (worker_attempts, worker_missed) = handle.join().unwrap();
            attempts += worker_attempts;
            missed += worker_missed;
        }
        for handle in spinners {
            let _ = handle.join();
        }
        assert!(attempts >= 40, "only {attempts} fast exits ran");
        assert_eq!(
            missed, 0,
            "{missed} of {attempts} fast exits lost their output"
        );
    }
}
