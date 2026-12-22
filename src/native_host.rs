//! Chrome native messaging host.
//!
//! Chrome launches this process and frames each JSON message with a 32-bit
//! native-endian length. Baton's host speaks newline-delimited JSON over a
//! Unix socket. This module is only the framing bridge; it owns no state.

use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::Value;

pub const MAX_CHROME_TO_HOST_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_HOST_TO_CHROME_BYTES: usize = 1024 * 1024;

#[cfg(unix)]
pub fn run(home: &Path, socket: Option<&Path>) -> Result<()> {
    use std::os::unix::net::UnixStream;

    let path = socket
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::serve::socket_path(home));
    let stream = UnixStream::connect(&path)
        .with_context(|| format!("connect native host to {}", path.display()))?;
    let mut socket_writer = stream.try_clone().context("clone host socket")?;
    let mut socket_reader = io::BufReader::new(stream);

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
            let value: Value = serde_json::from_str(line.trim()).context("host sent invalid JSON")?;
            write_frame(&mut stdout, &value)?;
        }
    });

    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    while let Some(message) = read_frame(&mut reader)? {
        let bytes = serde_json::to_vec(&message).context("encode native message")?;
        socket_writer.write_all(&bytes)?;
        socket_writer.write_all(b"\n")?;
        socket_writer.flush()?;
    }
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
        anyhow::bail!("native message is {length} bytes, over the {MAX_CHROME_TO_HOST_BYTES} limit");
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
        let value = serde_json::json!({"v": 1, "id": 7, "command": "ping"});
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
        let value = serde_json::json!({"data": "x".repeat(MAX_HOST_TO_CHROME_BYTES)});
        let error = write_frame(&mut bytes, &value).unwrap_err();
        assert!(error.to_string().contains("over Chrome's"));
        assert!(bytes.is_empty());
    }

    #[test]
    fn a_closed_stdin_ends_the_host() {
        assert!(read_frame(&mut &[][..]).unwrap().is_none());
    }
}
