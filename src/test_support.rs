//! Helpers shared by tests that spawn a generated executable.

#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

/// Serializes tests that mutate process-wide env vars other tests read, such
/// as `BATON_GH_BIN` and editor overrides.
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Writes and makes a fake executable, then renames it into place. A path that
/// was open for writing cannot be executed on Linux (`ETXTBSY`), so the rename
/// removes that window. A loaded overlay filesystem can still refuse the first
/// exec briefly after the rename, so probe the script once and wait out that
/// error before returning it.
#[cfg(unix)]
pub(crate) fn write_executable(script: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    let staging = script.with_extension("staging");
    std::fs::write(&staging, body).unwrap();
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&staging, script).unwrap();
    // Only the spawn is probed: a fake may be a long-running inhibitor, so
    // stop the probe child instead of waiting for it to exit.
    let mut busy = None;
    for _ in 0..40 {
        match std::process::Command::new(script)
            .arg("baton-readiness-probe")
            .spawn()
        {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                busy = Some(error);
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Err(_) => return,
        }
    }
    panic!(
        "fake command never became executable: {}",
        busy.expect("the loop ran at least once")
    );
}
