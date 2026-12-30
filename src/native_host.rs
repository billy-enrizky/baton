//! Chrome native messaging host.
//!
//! Chrome launches this process and frames each JSON message with a 32-bit
//! native-endian length. Baton's host speaks newline-delimited JSON over a
//! Unix socket. This module is the framing, credential, and on-demand startup
//! bridge. It starts `baton serve` when the socket is not live, then leaves
//! turns, terminals, and durable state to that server.

use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

pub const MAX_CHROME_TO_HOST_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_HOST_TO_CHROME_BYTES: usize = 1024 * 1024;

/// The fields a host reports in its `ping` reply. The commit and version were
/// added with the helper update handshake, so a host that answers without them
/// predates it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostPingReply {
    version: Option<String>,
    commit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostProbe {
    Current,
    Outdated,
    NoAnswer,
}

const NATIVE_HOST_PING_LINE_LIMIT: usize = 8 * 1024;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct Credentials {
    grant_id: String,
    secret: String,
    #[serde(default)]
    scopes: Vec<String>,
}

fn credentials_path(home: &Path) -> PathBuf {
    home.join("native-host").join("credentials.json")
}

fn read_credentials(home: &Path) -> Option<Credentials> {
    let bytes = std::fs::read(credentials_path(home)).ok()?;
    let credentials: Credentials = serde_json::from_slice(&bytes).ok()?;
    // Older native hosts minted a grant without the settings scope. Treat it
    // as absent so the next request bootstraps an upgraded credential.
    credentials
        .scopes
        .iter()
        .any(|scope| scope == "settings")
        .then_some(credentials)
}

fn write_credentials(home: &Path, credentials: &Credentials) -> Result<()> {
    let path = credentials_path(home);
    if let Some(parent) = path.parent() {
        crate::claim::create_private_dir(parent)?;
    }
    let bytes = serde_json::to_vec(credentials)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("write {}", path.display()))?;
        file.write_all(&bytes)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, &bytes).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

fn inject_credentials(message: &mut Value, credentials: &Credentials) {
    if let Some(object) = message.as_object_mut() {
        object.insert("grant_id".to_string(), json!(credentials.grant_id));
        object.insert("secret".to_string(), json!(credentials.secret));
    }
}

/// Blocking host-socket stream the native host bridges Chrome to. Unix uses a
/// Unix socket; Windows uses a handle to the per-user named pipe opened with
/// std file I/O.
trait BridgeStream: Read + Write + Send + 'static {
    fn duplicate(&self) -> io::Result<Self>
    where
        Self: Sized;
    /// Wakes the reader thread blocked on the stream before dropping it.
    fn shutdown_both(&mut self);
    /// Mints the first grant through the host's native-bootstrap command and
    /// stores it under the private Baton home.
    fn bootstrap(&mut self, home: &Path) -> Result<Credentials>;
    /// Sends one ping and reads its reply line without consuming bytes past
    /// the line, so the bridge can reuse the stream afterwards.
    fn ping_host(&mut self) -> Option<HostPingReply>;
}

#[cfg(unix)]
impl BridgeStream for std::os::unix::net::UnixStream {
    fn duplicate(&self) -> io::Result<Self> {
        self.try_clone()
    }

    fn shutdown_both(&mut self) {
        let _ = self.shutdown(std::net::Shutdown::Both);
    }

    fn bootstrap(&mut self, home: &Path) -> Result<Credentials> {
        use std::time::Duration;
        self.set_read_timeout(Some(Duration::from_secs(10)))?;
        write_bootstrap_request(self)?;
        let mut reader = io::BufReader::new(self.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        self.set_read_timeout(None)?;
        finish_bootstrap(&line, home)
    }

    fn ping_host(&mut self) -> Option<HostPingReply> {
        use std::time::Duration;
        write_ping_request(self).ok()?;
        self.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let reply = read_ping_reply(self);
        let _ = self.set_read_timeout(None);
        reply
    }
}

#[cfg(windows)]
impl BridgeStream for std::fs::File {
    fn duplicate(&self) -> io::Result<Self> {
        self.try_clone()
    }

    fn shutdown_both(&mut self) {
        // Closing a blocking named-pipe handle does not wake a pending read.
        // Chrome closes the native port and this process exits, which ends
        // the reader thread.
    }

    fn bootstrap(&mut self, home: &Path) -> Result<Credentials> {
        // A blocking named-pipe read has no timeout, so read on a helper
        // thread and bound the wait: a wedged host cannot freeze the port.
        use std::sync::mpsc;
        use std::time::Duration;
        write_bootstrap_request(self)?;
        let mut reader = io::BufReader::new(self.try_clone()?);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let result = reader.read_line(&mut line).map(|_| line);
            let _ = sender.send(result);
        });
        match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(result) => finish_bootstrap(&result?, home),
            Err(_) => anyhow::bail!("native host bootstrap timed out"),
        }
    }

    fn ping_host(&mut self) -> Option<HostPingReply> {
        // A blocking named-pipe read has no timeout, so read on a helper
        // thread and bound the wait. A lost reply leaves the bridge on the
        // stream it already has.
        use std::sync::mpsc;
        use std::time::Duration;
        write_ping_request(self).ok()?;
        let mut reader = self.try_clone().ok()?;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(read_ping_reply(&mut reader));
        });
        receiver.recv_timeout(Duration::from_secs(5)).ok().flatten()
    }
}

fn write_bootstrap_request(stream: &mut impl Write) -> Result<()> {
    let request = json!({"v": 1, "id": "native-bootstrap", "command": "native-bootstrap"});
    stream.write_all(&serde_json::to_vec(&request)?)?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}

fn write_ping_request(writer: &mut impl Write) -> io::Result<()> {
    writer.write_all(
        b"{\"v\":1,\"kind\":\"request\",\"id\":\"native-host-ping\",\"command\":\"ping\"}\n",
    )?;
    writer.flush()
}

/// Reads one bounded newline-delimited ping reply. A malformed line, a
/// non-pong response, or a read error returns `None`.
fn read_ping_reply(reader: &mut impl Read) -> Option<HostPingReply> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                line.push(byte[0]);
                if line.len() > NATIVE_HOST_PING_LINE_LIMIT {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    let value: Value = serde_json::from_slice(&line).ok()?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let result = value.get("result")?;
    if result.get("pong").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let field = |key: &str| {
        result
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    Some(HostPingReply {
        version: field("version"),
        commit: field("commit"),
    })
}

fn classify_host_ping(
    reply: Option<&HostPingReply>,
    local_commit: &str,
    local_version: &str,
) -> HostProbe {
    match reply {
        None => HostProbe::NoAnswer,
        Some(reply)
            if reply.commit.as_deref() == Some(local_commit)
                && reply.version.as_deref() == Some(local_version) =>
        {
            HostProbe::Current
        }
        Some(_) => HostProbe::Outdated,
    }
}

/// Replaces a live host that is serving a different build. A current host, an
/// unanswered ping, or a host that does not stop keeps the connected stream,
/// so a failed replacement never drops the user's connection.
fn connect_current_host<S: BridgeStream, F>(home: &Path, mut stream: S, reconnect: F) -> Result<S>
where
    F: FnOnce() -> Result<S>,
{
    let probe = classify_host_ping(
        stream.ping_host().as_ref(),
        crate::version::COMMIT,
        env!("CARGO_PKG_VERSION"),
    );
    if probe != HostProbe::Outdated {
        return Ok(stream);
    }
    // The live host was started by an older helper. Its store schema can be
    // older than this build, so the claim read ignores the schema gate; stop
    // only the process the claim names, then let this build take over the socket.
    let _ = crate::host::stop(home);
    let still_running = crate::host::status(home)
        .map(|status| status.running)
        .unwrap_or(true);
    if still_running {
        return Ok(stream);
    }
    reconnect()
}

fn finish_bootstrap(line: &str, home: &Path) -> Result<Credentials> {
    let response: Value = serde_json::from_str(line.trim()).context("bootstrap response")?;
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        anyhow::bail!("native host bootstrap failed: {response}");
    }
    let result = response
        .get("result")
        .ok_or_else(|| anyhow::anyhow!("bootstrap response has no result"))?;
    let credentials = Credentials {
        grant_id: result
            .get("grant_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("bootstrap response has no grant id"))?
            .to_string(),
        secret: result
            .get("secret")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("bootstrap response has no secret"))?
            .to_string(),
        scopes: vec![
            "read".to_string(),
            "operate".to_string(),
            "approve".to_string(),
            "settings".to_string(),
        ],
    };
    write_credentials(home, &credentials)?;
    Ok(credentials)
}

fn serve_log(home: &Path) -> Result<(PathBuf, std::fs::File)> {
    let log_dir = home.join("native-host");
    crate::claim::create_private_dir(&log_dir)?;
    let log_path = log_dir.join("serve.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("open {}", log_path.display()))?;
    Ok((log_path, log))
}

#[cfg(unix)]
fn start_server(home: &Path, socket: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let executable = std::env::current_exe().context("locate the baton executable")?;
    let (log_path, log) = serve_log(home)?;
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .arg("--socket")
        .arg(socket)
        .env("BATON_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    // Detach into a new session so Chrome does not wait on the server when the
    // native messaging port closes.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
        .spawn()
        .with_context(|| format!("start baton serve; log {}", log_path.display()))?;
    Ok(())
}

#[cfg(windows)]
fn start_server(home: &Path, pipe: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let executable = std::env::current_exe().context("locate the baton executable")?;
    let (log_path, log) = serve_log(home)?;
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .arg("--socket")
        .arg(pipe)
        .env("BATON_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        // No console and a new process group, so closing Chrome's native port
        // cannot take the server down with the host process.
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    command
        .spawn()
        .with_context(|| format!("start baton serve; log {}", log_path.display()))?;
    Ok(())
}

#[cfg(windows)]
fn connect_pipe(pipe: &Path) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe)
}

#[cfg(unix)]
fn connect_or_start(home: &Path, socket: &Path) -> Result<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    if let Ok(stream) = UnixStream::connect(socket) {
        return Ok(stream);
    }
    start_server(home, socket)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_error = None;
    while Instant::now() < deadline {
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                last_error = Some(error);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let log = home.join("native-host").join("serve.log");
    Err(anyhow::anyhow!(
        "Baton host did not start at {} within 15s ({}); see {}",
        socket.display(),
        last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "no socket".to_string()),
        log.display()
    ))
}

#[cfg(windows)]
fn connect_or_start(home: &Path, pipe: &Path) -> Result<std::fs::File> {
    use std::time::{Duration, Instant};

    if let Ok(stream) = connect_pipe(pipe) {
        return Ok(stream);
    }
    start_server(home, pipe)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_error = None;
    while Instant::now() < deadline {
        match connect_pipe(pipe) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                last_error = Some(error);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let log = home.join("native-host").join("serve.log");
    Err(anyhow::anyhow!(
        "Baton host did not start at {} within 15s ({}); see {}",
        pipe.display(),
        last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "no pipe".to_string()),
        log.display()
    ))
}

/// Bridges Chrome's native messaging frames to the local host. The host is
/// started on demand unless `BATON_NATIVE_HOST_NO_AUTOSTART` is set.
#[cfg(any(unix, windows))]
pub fn run(home: &Path, socket: Option<&Path>) -> Result<()> {
    let path = socket
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::serve::socket_path(home));
    let no_autostart = matches!(
        std::env::var("BATON_NATIVE_HOST_NO_AUTOSTART").as_deref(),
        Ok("1") | Ok("true")
    );
    #[cfg(unix)]
    let mut stream = if no_autostart {
        std::os::unix::net::UnixStream::connect(&path)
            .with_context(|| format!("connect native host to {}", path.display()))?
    } else {
        connect_or_start(home, &path)?
    };
    #[cfg(windows)]
    let mut stream = {
        let pipe = crate::serve::windows_pipe_path(&path.to_string_lossy());
        if no_autostart {
            connect_pipe(&pipe)
                .with_context(|| format!("connect native host to {}", pipe.display()))?
        } else {
            connect_or_start(home, &pipe)?
        }
    };
    if !no_autostart {
        #[cfg(unix)]
        {
            stream = connect_current_host(home, stream, || connect_or_start(home, &path))?;
        }
        #[cfg(windows)]
        {
            let pipe = crate::serve::windows_pipe_path(&path.to_string_lossy());
            stream = connect_current_host(home, stream, || connect_or_start(home, &pipe))?;
        }
    }
    run_bridge(home, stream)
}

#[cfg(not(any(unix, windows)))]
pub fn run(_home: &Path, _socket: Option<&Path>) -> Result<()> {
    anyhow::bail!("the native messaging host is not supported on this platform")
}

fn run_bridge<S: BridgeStream>(home: &Path, mut stream: S) -> Result<()> {
    let credentials = match read_credentials(home) {
        Some(credentials) => credentials,
        None => stream.bootstrap(home)?,
    };
    let mut socket_writer = stream.duplicate().context("clone host socket")?;
    let mut socket_shutdown = stream.duplicate().context("clone host socket")?;
    let mut socket_reader = io::BufReader::new(stream);
    let credentials_file = credentials_path(home);
    // A native host is a short-lived bridge, not the server. When either side
    // closes, return from `run` so main exits and Chrome sees the port go away
    // instead of talking to a process whose host reader already stopped.
    let (done_sender, done_receiver) = std::sync::mpsc::channel::<Result<()>>();

    let host_done = done_sender.clone();
    std::thread::spawn(move || {
        let result = (|| -> Result<()> {
            let mut line = String::new();
            loop {
                line.clear();
                if socket_reader.read_line(&mut line)? == 0 {
                    return Ok(());
                }
                if line.trim().is_empty() {
                    continue;
                }
                let value: Value =
                    serde_json::from_str(line.trim()).context("host sent invalid JSON")?;
                if matches!(
                    value.pointer("/error/code").and_then(Value::as_str),
                    Some("revoked" | "expired" | "bad_secret")
                ) {
                    let _ = std::fs::remove_file(&credentials_file);
                    return Ok(());
                }
                write_frame(&mut io::stdout().lock(), &value)?;
            }
        })();
        let _ = host_done.send(result);
    });

    let stdin_done = done_sender;
    std::thread::spawn(move || {
        let result = (|| -> Result<()> {
            let stdin = io::stdin();
            let mut reader = io::BufReader::new(stdin.lock());
            while let Some(mut message) = read_frame(&mut reader)? {
                if message.get("command").and_then(Value::as_str) == Some("native-bootstrap") {
                    let id = message.get("id").cloned().unwrap_or(Value::Null);
                    let refusal = json!({
                        "v": 1,
                        "kind": "response",
                        "id": id,
                        "ok": false,
                        "error": {"code": "not_permitted", "message": "native bootstrap is host-only"},
                    });
                    write_frame(&mut io::stdout().lock(), &refusal)?;
                    continue;
                }
                inject_credentials(&mut message, &credentials);
                let bytes = serde_json::to_vec(&message).context("encode native message")?;
                socket_writer.write_all(&bytes)?;
                socket_writer.write_all(b"\n")?;
                socket_writer.flush()?;
            }
            // Chrome closed the native port. Wake the host reader so the
            // server stays alive for other native hosts or reconnects.
            socket_writer.shutdown_both();
            Ok(())
        })();
        let _ = stdin_done.send(result);
    });

    let result = done_receiver
        .recv()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("native host bridge stopped unexpectedly")));
    socket_shutdown.shutdown_both();
    result
}

fn read_frame(reader: &mut impl Read) -> Result<Option<Value>> {
    let mut length = [0_u8; 4];
    match reader.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error).context("read native message length"),
    }
    let length = u32::from_ne_bytes(length) as usize;
    if length > MAX_CHROME_TO_HOST_BYTES {
        anyhow::bail!(
            "native message is {length} bytes, over the {MAX_CHROME_TO_HOST_BYTES} limit"
        );
    }
    let mut bytes = vec![0_u8; length];
    reader
        .read_exact(&mut bytes)
        .context("read native message body")?;
    Ok(Some(
        serde_json::from_slice(&bytes).context("native message is not JSON")?,
    ))
}

fn write_frame(writer: &mut impl Write, value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(value).context("encode native response")?;
    if bytes.len() > MAX_HOST_TO_CHROME_BYTES {
        anyhow::bail!(
            "native response is {} bytes, over Chrome's {MAX_HOST_TO_CHROME_BYTES} limit",
            bytes.len()
        );
    }
    writer.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_round_trips_native_endian_json() {
        let mut bytes = Vec::new();
        let value = json!({"v": 1, "id": 7, "command": "ping"});
        write_frame(&mut bytes, &value).unwrap();
        let decoded = read_frame(&mut bytes.as_slice()).unwrap().unwrap();
        assert_eq!(decoded, value);
    }

    #[test]
    fn a_chrome_frame_over_the_limit_is_refused() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&((MAX_CHROME_TO_HOST_BYTES as u32) + 1).to_ne_bytes());
        let error = read_frame(&mut bytes.as_slice()).unwrap_err();
        assert!(error.to_string().contains("over the"));
    }

    #[test]
    fn a_host_frame_over_the_chrome_limit_is_refused() {
        let mut bytes = Vec::new();
        let value = json!({"data": "x".repeat(MAX_HOST_TO_CHROME_BYTES)});
        let error = write_frame(&mut bytes, &value).unwrap_err();
        assert!(error.to_string().contains("over Chrome's"));
        assert!(bytes.is_empty());
    }

    #[test]
    fn a_closed_stdin_ends_the_host() {
        assert!(read_frame(&mut &[][..]).unwrap().is_none());
    }

    #[test]
    fn a_ping_reply_reads_the_build_and_leaves_the_rest_of_the_stream() {
        let mut cursor = io::Cursor::new(
            b"{\"ok\":true,\"result\":{\"pong\":true,\"version\":\"0.4.404\",\"commit\":\"abc\"}}\nNEXT"
                .to_vec(),
        );
        let reply = read_ping_reply(&mut cursor).unwrap();
        assert_eq!(reply.version.as_deref(), Some("0.4.404"));
        assert_eq!(reply.commit.as_deref(), Some("abc"));
        let mut rest = String::new();
        cursor.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "NEXT");
    }

    #[test]
    fn a_ping_without_the_build_handshake_marks_the_host_outdated() {
        let mut old = io::Cursor::new(b"{\"ok\":true,\"result\":{\"pong\":true}}\n".to_vec());
        let reply = read_ping_reply(&mut old).unwrap();
        assert_eq!(reply.commit, None);
        assert_eq!(
            classify_host_ping(Some(&reply), "abc", "0.4.404"),
            HostProbe::Outdated
        );

        let current = HostPingReply {
            version: Some("0.4.404".to_string()),
            commit: Some("abc".to_string()),
        };
        assert_eq!(
            classify_host_ping(Some(&current), "abc", "0.4.404"),
            HostProbe::Current
        );
        let other = HostPingReply {
            version: Some("0.4.404".to_string()),
            commit: Some("def".to_string()),
        };
        assert_eq!(
            classify_host_ping(Some(&other), "abc", "0.4.404"),
            HostProbe::Outdated
        );
        let other_version = HostPingReply {
            version: Some("0.4.405".to_string()),
            commit: Some("abc".to_string()),
        };
        assert_eq!(
            classify_host_ping(Some(&other_version), "abc", "0.4.404"),
            HostProbe::Outdated
        );
        assert_eq!(
            classify_host_ping(None, "abc", "0.4.404"),
            HostProbe::NoAnswer
        );
    }

    #[test]
    fn a_ping_reply_over_the_line_limit_or_of_another_shape_is_rejected() {
        let mut long = io::Cursor::new(vec![b'x'; NATIVE_HOST_PING_LINE_LIMIT + 2]);
        assert!(read_ping_reply(&mut long).is_none());

        let mut error = io::Cursor::new(
            b"{\"ok\":false,\"error\":{\"code\":\"internal\",\"message\":\"no\"}}\n".to_vec(),
        );
        assert!(read_ping_reply(&mut error).is_none());

        let mut other = io::Cursor::new(b"{\"ok\":true,\"result\":{\"pong\":false}}\n".to_vec());
        assert!(read_ping_reply(&mut other).is_none());
    }

    #[test]
    fn credentials_round_trip_and_are_injected() {
        let home = tempfile::tempdir().unwrap();
        let credentials = Credentials {
            grant_id: "grant-1".to_string(),
            secret: "secret-1".to_string(),
            scopes: vec!["read".to_string(), "settings".to_string()],
        };
        write_credentials(home.path(), &credentials).unwrap();
        assert_eq!(read_credentials(home.path()), Some(credentials.clone()));
        let mut message = json!({"v": 1, "id": 1, "command": "status"});
        inject_credentials(&mut message, &credentials);
        assert_eq!(message["grant_id"], "grant-1");
        assert_eq!(message["secret"], "secret-1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(credentials_path(home.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
