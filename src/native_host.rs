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

#[cfg(unix)]
fn bootstrap(stream: &mut std::os::unix::net::UnixStream, home: &Path) -> Result<Credentials> {
    use std::time::Duration;

    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let request = json!({"v": 1, "id": "native-bootstrap", "command": "native-bootstrap"});
    stream.write_all(&serde_json::to_vec(&request)?)?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut reader = io::BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    stream.set_read_timeout(None)?;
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

#[cfg(unix)]
fn start_server(home: &Path, socket: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let executable = std::env::current_exe().context("locate the baton executable")?;
    let log_dir = home.join("native-host");
    crate::claim::create_private_dir(&log_dir)?;
    let log_path = log_dir.join("serve.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("open {}", log_path.display()))?;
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

#[cfg(unix)]
pub fn run(home: &Path, socket: Option<&Path>) -> Result<()> {
    use std::os::unix::net::UnixStream;

    let path = socket
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::serve::socket_path(home));
    let no_autostart = matches!(
        std::env::var("BATON_NATIVE_HOST_NO_AUTOSTART").as_deref(),
        Ok("1") | Ok("true")
    );
    let mut stream = if no_autostart {
        UnixStream::connect(&path)
            .with_context(|| format!("connect native host to {}", path.display()))?
    } else {
        connect_or_start(home, &path)?
    };
    let credentials = match read_credentials(home) {
        Some(credentials) => credentials,
        None => bootstrap(&mut stream, home)?,
    };
    let mut socket_writer = stream.try_clone().context("clone host socket")?;
    let mut socket_reader = io::BufReader::new(stream);
    let credentials_file = credentials_path(home);

    let reader_thread = std::thread::spawn(move || -> Result<()> {
        let mut stdout = io::stdout().lock();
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
            write_frame(&mut stdout, &value)?;
        }
    });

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
            let mut stdout = io::stdout().lock();
            write_frame(&mut stdout, &refusal)?;
            continue;
        }
        inject_credentials(&mut message, &credentials);
        let bytes = serde_json::to_vec(&message).context("encode native message")?;
        socket_writer.write_all(&bytes)?;
        socket_writer.write_all(b"\n")?;
        socket_writer.flush()?;
    }
    // Chrome closed the native port. Shut down the server side so the reader
    // thread can finish even when the auto-started server stays alive.
    let _ = socket_writer.shutdown(std::net::Shutdown::Both);
    drop(socket_writer);
    let _ = reader_thread.join();
    Ok(())
}

#[cfg(not(unix))]
pub fn run(_home: &Path, _socket: Option<&Path>) -> Result<()> {
    anyhow::bail!("the native messaging host needs the Unix host socket")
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
