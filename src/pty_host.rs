//! Host-owned PTY sessions for remote surfaces.
//!
//! A session outlives any one socket connection, so a browser can reload or
//! reconnect without losing its terminal. The registry owns the processes and
//! drops them when the host shuts down.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use base64::Engine;
use serde_json::{json, Value};

use crate::pty::PtySession;

pub const PTY_CHUNK_BYTES: usize = 256 * 1024;
const PTY_INPUT_BYTES: usize = 64 * 1024;

#[derive(Clone, Default)]
pub struct PtyRegistry {
    sessions: Arc<Mutex<HashMap<String, PtySession>>>,
    input: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl PtyRegistry {
    pub fn open(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let session = PtySession::open(program, args, cwd, &[], cols, rows, (0, 0))?;
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.clone(), session);
        self.input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.clone(), Vec::new());
        Ok(id)
    }

    /// Writes to the child and returns the submitted command when the input
    /// contains Enter, so the caller can audit the command rather than each
    /// keystroke.
    pub fn write(&self, id: &str, data: &[u8]) -> Result<Option<String>> {
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let session = sessions
                .get_mut(id)
                .ok_or_else(|| anyhow::anyhow!("no pty session matches {id}"))?;
            session.write(data)?;
        }
        let mut input = self
            .input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let pending = input
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("no pty session matches {id}"))?;
        pending.extend_from_slice(data);
        if pending.len() > PTY_INPUT_BYTES {
            let excess = pending.len() - PTY_INPUT_BYTES;
            pending.drain(..excess);
        }
        if data.contains(&b'\n') || data.contains(&b'\r') {
            let command = String::from_utf8_lossy(&std::mem::take(pending))
                .chars()
                .take(4096)
                .collect();
            Ok(Some(command))
        } else {
            Ok(None)
        }
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<()> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = sessions
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("no pty session matches {id}"))?;
        session.resize(cols, rows, (0, 0))
    }

    pub fn snapshot(&self, id: &str) -> Result<Value> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = sessions
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("no pty session matches {id}"))?;
        let (bytes, truncated) = session.take_output_limited(PTY_CHUNK_BYTES);
        let finished = session.is_finished();
        let exit = session.try_wait()?;
        Ok(json!({
            "id": id,
            "output": base64::engine::general_purpose::STANDARD.encode(bytes),
            "truncated": truncated,
            "finished": finished,
            "exit": exit.map(|exit| json!({"code": exit.code, "signal": exit.signal})),
        }))
    }

    /// Returns the bounded screen history once and clears the pending window,
    /// so a reconnecting surface can repaint without duplicating new output.
    pub fn attach(&self, id: &str) -> Result<Value> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = sessions
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("no pty session matches {id}"))?;
        let snapshot = session.attach(PTY_CHUNK_BYTES);
        let exit = session.try_wait()?;
        Ok(json!({
            "id": id,
            "output": base64::engine::general_purpose::STANDARD.encode(snapshot.bytes),
            "truncated": snapshot.truncated,
            "finished": snapshot.finished,
            "exit": exit.map(|exit| json!({"code": exit.code, "signal": exit.signal})),
        }))
    }

    pub fn close(&self, id: &str) -> Result<()> {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        self.input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(id);
        match removed {
            Some(_) => Ok(()),
            None => anyhow::bail!("no pty session matches {id}"),
        }
    }
}

pub fn default_cwd(home: &Path) -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| home.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_session_is_an_error() {
        let registry = PtyRegistry::default();
        assert!(registry.write("missing", b"x").is_err());
        assert!(registry.resize("missing", 80, 24).is_err());
        assert!(registry.snapshot("missing").is_err());
        assert!(registry.close("missing").is_err());
    }

    #[test]
    fn write_returns_the_command_when_enter_arrives() {
        let registry = PtyRegistry::default();
        let shell = crate::shell::default_shell();
        let id = registry
            .open(
                shell.to_string_lossy().as_ref(),
                &["-c".to_string(), "cat".to_string()],
                std::env::current_dir().unwrap().as_path(),
                80,
                24,
            )
            .unwrap();
        assert!(registry.write(&id, b"echo hi").unwrap().is_none());
        let command = registry.write(&id, b"\r").unwrap().expect("enter submits");
        assert!(command.contains("echo hi"), "{command:?}");
        registry.close(&id).unwrap();
    }

    #[test]
    fn a_session_runs_a_command_and_reports_output() {
        let registry = PtyRegistry::default();
        let shell = crate::shell::default_shell();
        let id = registry
            .open(
                shell.to_string_lossy().as_ref(),
                &["-c".to_string(), "printf pty-ok".to_string()],
                std::env::current_dir().unwrap().as_path(),
                80,
                24,
            )
            .unwrap();
        let mut output = Vec::new();
        for _ in 0..100 {
            let snapshot = registry.snapshot(&id).unwrap();
            let chunk = base64::engine::general_purpose::STANDARD
                .decode(snapshot["output"].as_str().unwrap())
                .unwrap();
            output.extend_from_slice(&chunk);
            if snapshot["finished"] == true {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(String::from_utf8_lossy(&output).contains("pty-ok"));
        registry.close(&id).unwrap();
    }

    #[test]
    fn attach_returns_scrollback_and_clears_pending_output() {
        let registry = PtyRegistry::default();
        let shell = crate::shell::default_shell();
        let id = registry
            .open(
                shell.to_string_lossy().as_ref(),
                &["-c".to_string(), "printf attach-ok".to_string()],
                std::env::current_dir().unwrap().as_path(),
                80,
                24,
            )
            .unwrap();
        let mut attached = Vec::new();
        for _ in 0..100 {
            let snapshot = registry.attach(&id).unwrap();
            let chunk = base64::engine::general_purpose::STANDARD
                .decode(snapshot["output"].as_str().unwrap())
                .unwrap();
            attached.extend_from_slice(&chunk);
            if attached.windows(9).any(|window| window == b"attach-ok") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(String::from_utf8_lossy(&attached).contains("attach-ok"));
        let pending = registry.snapshot(&id).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(pending["output"].as_str().unwrap())
            .unwrap();
        assert!(bytes.is_empty(), "attach must clear the pending window");
        registry.close(&id).unwrap();
    }
}
