//! A bounded launch log a bug report can attach.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const KEEP: u32 = 2;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn path(home: &Path) -> PathBuf {
    home.join("logs").join("baton.log")
}

fn rotated(path: &Path, index: u32) -> PathBuf {
    let name = format!(
        "{}.{}",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "baton.log".into()),
        index
    );
    path.with_file_name(name)
}

/// Install one log for this process and record panics in it. A second call is
/// a no-op, and a log that cannot be opened never blocks the launch.
pub fn install(home: &Path) {
    let log = path(home);
    if LOG_PATH.set(log.clone()).is_err() {
        return;
    }
    let _ = install_at(home);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = append(&log, &format!("panic {info}"));
        previous(info);
    }));
}

fn install_at(home: &Path) -> std::io::Result<()> {
    let log = path(home);
    if let Some(parent) = log.parent() {
        fs::create_dir_all(parent)?;
    }
    rotate(&log)?;
    let cwd = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "-".into());
    append(
        &log,
        &format!(
            "start baton {} pid {} cwd {}\n",
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            cwd.replace(['\n', '\r'], " ")
        ),
    )
}

fn rotate(log: &Path) -> std::io::Result<()> {
    let Ok(metadata) = fs::metadata(log) else {
        return Ok(());
    };
    if metadata.len() <= MAX_BYTES {
        return Ok(());
    }
    let _ = fs::remove_file(rotated(log, KEEP));
    for index in (1..KEEP).rev() {
        let from = rotated(log, index);
        if from.exists() {
            let to = rotated(log, index + 1);
            let _ = fs::remove_file(&to);
            fs::rename(&from, &to)?;
        }
    }
    let _ = fs::remove_file(rotated(log, 1));
    fs::rename(log, rotated(log, 1))
}

fn append(log: &Path, line: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(log)?;
    file.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_line_names_the_version_and_pid() {
        let home = tempfile::tempdir().unwrap();
        install_at(home.path()).unwrap();
        let text = fs::read_to_string(path(home.path())).unwrap();
        assert!(text.starts_with("start baton "), "{text}");
        assert!(
            text.contains(&format!(" pid {} ", std::process::id())),
            "{text}"
        );
        assert!(text.contains(" cwd "), "{text}");
    }

    #[test]
    fn an_oversized_log_rotates_and_keeps_two_old_files() {
        let home = tempfile::tempdir().unwrap();
        let log = path(home.path());
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        rotate(&log).unwrap();
        assert!(!log.exists());
        assert!(rotated(&log, 1).exists());
        fs::write(&log, vec![b'y'; MAX_BYTES as usize + 1]).unwrap();
        rotate(&log).unwrap();
        assert_eq!(fs::read(rotated(&log, 1)).unwrap()[0], b'y');
        assert_eq!(fs::read(rotated(&log, 2)).unwrap()[0], b'x');
        fs::write(&log, vec![b'z'; MAX_BYTES as usize + 1]).unwrap();
        rotate(&log).unwrap();
        assert_eq!(fs::read(rotated(&log, 1)).unwrap()[0], b'z');
        assert_eq!(fs::read(rotated(&log, 2)).unwrap()[0], b'y');
        assert!(!rotated(&log, 3).exists());
    }
}
