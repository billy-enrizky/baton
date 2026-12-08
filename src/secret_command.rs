//! Runs a configured secret-fetch command with a timeout and a bounded,
//! one-line output. The command inherits the environment and receives
//! `BATON_PROVIDER` and `BATON_KEY_NAME`. Its stderr is discarded so a secret
//! cannot reach the terminal through an error message.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const MAX_ARGS: usize = 32;
pub const MAX_ARG_BYTES: usize = 512;
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(5);
const CACHE_TTL: Duration = Duration::from_secs(30);

pub fn validate(argv: &[String]) -> Result<()> {
    if argv.is_empty() {
        bail!("apiKeyCommand is empty");
    }
    if argv.len() > MAX_ARGS {
        bail!("apiKeyCommand has more than {MAX_ARGS} arguments");
    }
    if argv[0].trim().is_empty() {
        bail!("apiKeyCommand has an empty program");
    }
    for arg in argv {
        if arg.len() > MAX_ARG_BYTES {
            bail!("apiKeyCommand argument is longer than {MAX_ARG_BYTES} bytes");
        }
    }
    Ok(())
}

pub fn run(argv: &[String], provider: &str, key_name: &str) -> Result<String> {
    run_with_timeout(argv, provider, key_name, TIMEOUT)
}

/// Fetches a key at most once per command and key within the cache window, so
/// a warm-up, a model listing, and the turn's own environment share one call.
pub fn run_cached(argv: &[String], provider: &str, key_name: &str) -> Result<String> {
    let cache_key = format!("{provider}\u{1f}{key_name}\u{1f}{argv:?}");
    {
        let cache = cache().lock().unwrap_or_else(|error| error.into_inner());
        if let Some((at, value)) = cache.get(&cache_key) {
            if at.elapsed() < CACHE_TTL {
                return Ok(value.clone());
            }
        }
    }
    let value = run(argv, provider, key_name)?;
    cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(cache_key, (Instant::now(), value.clone()));
    Ok(value)
}

fn cache() -> &'static Mutex<HashMap<String, (Instant, String)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn run_with_timeout(
    argv: &[String],
    provider: &str,
    key_name: &str,
    timeout: Duration,
) -> Result<String> {
    validate(argv)?;
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env("BATON_PROVIDER", provider)
        .env("BATON_KEY_NAME", key_name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot start secret command {}", argv[0]))?;
    let mut stdout = child
        .stdout
        .take()
        .context("secret command stdout was not captured")?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 8192];
        let result = loop {
            match stdout.read(&mut buffer) {
                Ok(0) => break Ok(bytes),
                Ok(read) => {
                    if bytes.len() + read > MAX_OUTPUT_BYTES {
                        break Err(anyhow::anyhow!(
                            "secret command output is larger than {MAX_OUTPUT_BYTES} bytes"
                        ));
                    }
                    bytes.extend_from_slice(&buffer[..read]);
                }
                Err(error) => {
                    break Err(error).context("cannot read secret command output");
                }
            }
        };
        let _ = sender.send(result);
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("secret command timed out after {}s", timeout.as_secs());
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let bytes = receiver
        .recv_timeout(Duration::from_secs(1))
        .context("secret command output could not be read")??;
    if !status.success() {
        match status.code() {
            Some(code) => bail!("secret command exited {code}"),
            None => bail!("secret command ended by signal"),
        }
    }
    let text = String::from_utf8(bytes).context("secret command output is not UTF-8")?;
    let value = text.trim();
    if value.is_empty() {
        bail!("secret command printed no value");
    }
    if value.lines().count() > 1 {
        bail!("secret command printed more than one line");
    }
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_empty_and_oversized_commands() {
        assert!(validate(&[]).unwrap_err().to_string().contains("empty"));
        assert!(validate(&["".to_string()])
            .unwrap_err()
            .to_string()
            .contains("empty program"));
        let long = vec!["a".to_string(); MAX_ARGS + 1];
        assert!(validate(&long)
            .unwrap_err()
            .to_string()
            .contains("more than"));
        let long_arg = vec!["true".to_string(), "a".repeat(MAX_ARG_BYTES + 1)];
        assert!(validate(&long_arg)
            .unwrap_err()
            .to_string()
            .contains("longer than"));
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Vec<String> {
        vec!["sh".to_string(), "-c".to_string(), script.to_string()]
    }

    #[cfg(unix)]
    #[test]
    fn run_returns_one_line_and_passes_the_key_context() {
        let value = run(
            &shell(r#"printf '%s/%s/value' "$BATON_PROVIDER" "$BATON_KEY_NAME""#),
            "codex",
            "MY_KEY",
        )
        .unwrap();
        assert_eq!(value, "codex/MY_KEY/value");
    }

    #[cfg(unix)]
    #[test]
    fn run_reports_a_failed_exit_without_the_output() {
        let error = run(&shell("printf secret-value; exit 3"), "codex", "KEY").unwrap_err();
        assert!(error.to_string().contains("exited 3"), "{error}");
        assert!(!format!("{error:?}").contains("secret-value"));
    }

    #[cfg(unix)]
    #[test]
    fn run_rejects_empty_and_multi_line_output() {
        let empty = run(&shell("true"), "codex", "KEY").unwrap_err();
        assert!(empty.to_string().contains("no value"), "{empty}");
        let multi = run(&shell("printf 'one\\ntwo\\n'"), "codex", "KEY").unwrap_err();
        assert!(multi.to_string().contains("more than one line"), "{multi}");
    }

    #[cfg(unix)]
    #[test]
    fn run_times_out_without_waiting_for_the_child() {
        let started = Instant::now();
        let error = run_with_timeout(
            &shell("sleep 5"),
            "codex",
            "KEY",
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn run_refuses_oversized_output() {
        let error = run(&shell("yes a | head -c 70000"), "codex", "KEY").unwrap_err();
        assert!(error.to_string().contains("larger than"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn cached_command_runs_once_within_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let counter = dir.path().join("count");
        let script = format!("printf x >> {}; printf cached-value", counter.display());
        let argv = shell(&script);
        assert_eq!(
            run_cached(&argv, "cache-test", "KEY").unwrap(),
            "cached-value"
        );
        assert_eq!(
            run_cached(&argv, "cache-test", "KEY").unwrap(),
            "cached-value"
        );
        assert_eq!(std::fs::read_to_string(&counter).unwrap(), "x");
    }
}
