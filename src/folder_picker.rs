//! Native folder picker start and poll for the browser surface.
//!
//! A folder dialog blocks until the person answers, so the socket handler
//! starts the platform picker on a background thread and answers at once with
//! a pick id. A later poll returns the outcome, which keeps the Baton host lock
//! free while the dialog is open.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A picked folder that is never polled expires, so a closed extension tab
/// cannot keep a dialog result in memory forever.
pub const PICK_TTL: Duration = Duration::from_secs(600);
const MAX_PENDING: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickOutcome {
    Pending,
    Done(String),
    Cancelled,
    Error(String),
}

struct Entry {
    started: Instant,
    outcome: PickOutcome,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn registry() -> &'static Mutex<HashMap<String, Entry>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_id() -> String {
    let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("pick-{}-{sequence}", std::process::id())
}

fn prune(registry: &mut HashMap<String, Entry>, now: Instant) {
    registry.retain(|_, entry| now.duration_since(entry.started) < PICK_TTL);
}

#[derive(Debug, Clone)]
struct PickerCommand {
    program: String,
    args: Vec<String>,
}

#[cfg(all(unix, not(target_os = "macos")))]
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

fn platform_command(prompt: &str) -> Result<PickerCommand, String> {
    if let Ok(override_command) = std::env::var("BATON_FOLDER_PICKER_COMMAND") {
        let trimmed = override_command.trim();
        if !trimmed.is_empty() {
            return Ok(PickerCommand {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), trimmed.to_string()],
            });
        }
    }
    #[cfg(target_os = "macos")]
    {
        if !std::path::Path::new("/usr/bin/osascript").is_file() {
            return Err("no folder picker is available on this machine".to_string());
        }
        let escaped = prompt.replace('\\', "\\\\").replace('"', "\\\"");
        Ok(PickerCommand {
            program: "/usr/bin/osascript".to_string(),
            args: vec![
                "-e".to_string(),
                format!("POSIX path of (choose folder with prompt \"{escaped}\")"),
            ],
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if on_path("zenity") {
            return Ok(PickerCommand {
                program: "zenity".to_string(),
                args: vec![
                    "--file-selection".to_string(),
                    "--directory".to_string(),
                    format!("--title={prompt}"),
                ],
            });
        }
        if on_path("kdialog") {
            return Ok(PickerCommand {
                program: "kdialog".to_string(),
                args: vec![
                    "--getexistingdirectory".to_string(),
                    ".".to_string(),
                    "--title".to_string(),
                    prompt.to_string(),
                ],
            });
        }
        Err("no folder picker is available on this machine; install zenity or kdialog".to_string())
    }
    #[cfg(windows)]
    {
        let escaped = prompt.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $dialog.Description = '{escaped}'; \
             if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ [Console]::Out.Write($dialog.SelectedPath) }}"
        );
        Ok(PickerCommand {
            program: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-STA".to_string(),
                "-Command".to_string(),
                script,
            ],
        })
    }
}

fn chosen_path(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let trimmed = line.trim_end_matches('/');
    Some(if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    })
}

fn finish(command: &PickerCommand) -> PickOutcome {
    let output = match Command::new(&command.program)
        .args(&command.args)
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            return PickOutcome::Error(format!("cannot start the folder picker: {error}"));
        }
    };
    if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        return match chosen_path(&text) {
            Some(path) => PickOutcome::Done(path),
            None => PickOutcome::Cancelled,
        };
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lowered = stderr.to_ascii_lowercase();
    if output.status.code() == Some(1) || lowered.contains("cancel") || stderr.contains("-128") {
        return PickOutcome::Cancelled;
    }
    let message = if stderr.trim().is_empty() {
        "the folder picker failed".to_string()
    } else {
        stderr.trim().chars().take(300).collect()
    };
    PickOutcome::Error(message)
}

fn start_command(command: PickerCommand) -> Result<String, String> {
    let now = Instant::now();
    let mut entries = registry()
        .lock()
        .map_err(|_| "the folder picker registry is unavailable".to_string())?;
    prune(&mut entries, now);
    if entries.len() >= MAX_PENDING {
        return Err("too many folder pickers are open; answer or cancel one first".to_string());
    }
    let pick_id = next_id();
    entries.insert(
        pick_id.clone(),
        Entry {
            started: now,
            outcome: PickOutcome::Pending,
        },
    );
    let thread_id = pick_id.clone();
    std::thread::spawn(move || {
        let outcome = finish(&command);
        if let Ok(mut registry) = registry().lock() {
            if let Some(entry) = registry.get_mut(&thread_id) {
                entry.outcome = outcome;
            }
        }
    });
    Ok(pick_id)
}

/// Starts the platform folder picker and returns the id to poll.
pub fn start(prompt: &str) -> Result<String, String> {
    start_command(platform_command(prompt)?)
}

/// Takes the outcome for one pick. A pending pick stays registered; a finished
/// pick is removed after it is reported once.
pub fn poll(pick_id: &str) -> Option<PickOutcome> {
    let now = Instant::now();
    let mut registry = registry().lock().ok()?;
    prune(&mut registry, now);
    let outcome = registry.get(pick_id)?.outcome.clone();
    if outcome != PickOutcome::Pending {
        registry.remove(pick_id);
    }
    Some(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(pick_id: &str) -> PickOutcome {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match poll(pick_id) {
                Some(PickOutcome::Pending) => {
                    assert!(Instant::now() < deadline, "picker did not finish");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Some(outcome) => return outcome,
                None => panic!("the pick expired before it was polled"),
            }
        }
    }

    fn shell(script: &str) -> Result<String, String> {
        start_command(PickerCommand {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
        })
    }

    #[test]
    fn a_picked_folder_is_reported_once() {
        let pick_id = shell("printf '/tmp/chosen-folder\\n'").unwrap();
        assert_eq!(wait_for(&pick_id), PickOutcome::Done("/tmp/chosen-folder".into()));
        assert_eq!(poll(&pick_id), None, "a finished pick is reported once");
    }

    #[test]
    fn a_cancelled_picker_reports_cancelled() {
        let pick_id = shell("exit 1").unwrap();
        assert_eq!(wait_for(&pick_id), PickOutcome::Cancelled);
    }

    #[test]
    fn a_failed_picker_keeps_its_message() {
        let pick_id = shell("printf 'picker exploded\\n' >&2; exit 2").unwrap();
        match wait_for(&pick_id) {
            PickOutcome::Error(message) => assert!(message.contains("picker exploded")),
            other => panic!("expected an error outcome, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_choice_is_a_cancel() {
        let pick_id = shell("printf '\\n'").unwrap();
        assert_eq!(wait_for(&pick_id), PickOutcome::Cancelled);
    }

    #[test]
    fn polling_an_unknown_id_reports_none() {
        assert_eq!(poll("pick-does-not-exist"), None);
    }
}
