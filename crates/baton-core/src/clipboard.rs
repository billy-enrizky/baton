//! Small clipboard bridge with no GUI dependency. Supports an explicit
//! command override for tests and unusual environments.

use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

fn run_command(command: &str, args: &[&str], text: &str) -> Result<()> {
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let status = child.wait()?;
    if !status.success() {
        anyhow::bail!("{command} exited with {status}");
    }
    Ok(())
}

/// How long a pasted clipboard image stays on disk. The attachment marker keeps
/// the path, so a turn started later still reads the same file.
const PASTE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Writes the clipboard image, when one is present, under
/// `<home>/paste/clipboard-<ms>.png`. A clipboard without an image reads as
/// `None`; a missing platform tool is an error with the tool named.
pub fn read_image(home: &Path) -> Result<Option<PathBuf>> {
    let dir = home.join("paste");
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    prune_old_pastes(&dir);
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    let target = dir.join(format!("clipboard-{millis}.png"));
    if let Ok(command) = std::env::var("BATON_CLIPBOARD_IMAGE_COMMAND") {
        let command = command.trim();
        if !command.is_empty() {
            let status = Command::new(command)
                .arg(&target)
                .status()
                .with_context(|| format!("cannot run {command}"))?;
            return finish_image(target, status.success());
        }
    }
    #[cfg(target_os = "macos")]
    let result = read_macos_image(&target);
    #[cfg(target_os = "windows")]
    let result = read_windows_image(&target);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let result = read_linux_image(&target);
    result
}

fn finish_image(target: PathBuf, produced: bool) -> Result<Option<PathBuf>> {
    if !produced {
        return Ok(None);
    }
    let bytes = match std::fs::read(&target) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", target.display()))
        }
    };
    if bytes.is_empty() {
        let _ = std::fs::remove_file(&target);
        return Ok(None);
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        let _ = std::fs::remove_file(&target);
        anyhow::bail!("clipboard image is larger than 20 MiB");
    }
    if !bytes.starts_with(PNG_SIGNATURE) {
        let _ = std::fs::remove_file(&target);
        anyhow::bail!("clipboard data is not a PNG image");
    }
    Ok(Some(target))
}

/// Removes only this feature's old files: `clipboard-*.png` under the paste
/// directory. Anything else in the directory is left alone.
fn prune_old_pastes(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("clipboard-") && name.ends_with(".png")) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > PASTE_RETENTION);
        if old {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(target_os = "macos")]
fn read_macos_image(target: &Path) -> Result<Option<PathBuf>> {
    const SCRIPT: &str = r#"
on run argv
  set outPath to item 1 of argv
  try
    set imgData to the clipboard as «class PNGf»
  on error
    return "none"
  end try
  set outFile to POSIX file outPath
  set fh to open for access outFile with write permission
  set eof fh to 0
  write imgData to fh
  close access fh
  return "ok"
end run
"#;
    let output = Command::new("osascript")
        .arg("-e")
        .arg(SCRIPT)
        .arg(target)
        .output()
        .context("cannot run osascript to read the clipboard image")?;
    let text = String::from_utf8_lossy(&output.stdout);
    finish_image(
        target.to_path_buf(),
        output.status.success() && text.trim() == "ok",
    )
}

#[cfg(target_os = "windows")]
fn read_windows_image(target: &Path) -> Result<Option<PathBuf>> {
    const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $img=[System.Windows.Forms.Clipboard]::GetImage(); if ($img -ne $null) { $img.Save($args[0],[System.Drawing.Imaging.ImageFormat]::Png) }";
    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", SCRIPT])
        .arg(target)
        .status()
        .context("cannot run powershell to read the clipboard image")?;
    finish_image(target.to_path_buf(), status.success())
}

/// WSL reaches the Windows clipboard through `powershell.exe`. The PNG comes
/// back as base64 on stdout because a Windows process cannot write a Linux
/// path directly, and a Windows clipboard image has no Wayland or X11 owner.
const WSL_IMAGE_SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $img=[System.Windows.Forms.Clipboard]::GetImage(); if ($img -eq $null) { exit 3 }; $ms=New-Object System.IO.MemoryStream; $img.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png); [Convert]::ToBase64String($ms.ToArray())";

#[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
fn is_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::env::var_os("WSL_INTEROP").is_some()
        || std::fs::read_to_string("/proc/version")
            .map(|version| {
                let version = version.to_ascii_lowercase();
                version.contains("microsoft") || version.contains("wsl")
            })
            .unwrap_or(false)
}

#[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
fn read_wsl_image(target: &Path) -> Result<Option<PathBuf>> {
    read_wsl_image_with(target, "powershell.exe")
}

fn read_wsl_image_with(target: &Path, powershell: &str) -> Result<Option<PathBuf>> {
    let output = match Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            WSL_IMAGE_SCRIPT,
        ])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot run {powershell}")),
    };
    if !output.status.success() {
        // Exit 3 is the script's "no image" answer; any other failure is also
        // reported as no image so another reader can still answer.
        return Ok(None);
    }
    let encoded: String = String::from_utf8_lossy(&output.stdout)
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if encoded.is_empty() {
        return Ok(None);
    }
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .with_context(|| format!("{powershell} returned data that is not base64"))?;
    std::fs::write(target, bytes).with_context(|| format!("cannot write {}", target.display()))?;
    finish_image(target.to_path_buf(), true)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn read_linux_image(target: &Path) -> Result<Option<PathBuf>> {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-paste", &["--no-newline", "--type", "image/png"]),
        (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-o"],
        ),
    ];
    let mut errors = Vec::new();
    for (command, args) in candidates {
        let output = match Command::new(command).args(*args).output() {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                errors.push(format!("{command}: not found"));
                continue;
            }
            Err(error) => {
                errors.push(format!("{command}: {error}"));
                continue;
            }
        };
        if !output.status.success() || output.stdout.is_empty() {
            errors.push(format!("{command}: no image"));
            continue;
        }
        std::fs::write(target, &output.stdout)
            .with_context(|| format!("cannot write {}", target.display()))?;
        return finish_image(target.to_path_buf(), true);
    }
    if is_wsl() {
        match read_wsl_image(target) {
            Ok(Some(path)) => return Ok(Some(path)),
            Ok(None) => errors.push("powershell.exe: no image".to_string()),
            Err(error) => errors.push(format!("powershell.exe: {error}")),
        }
    }
    if errors.iter().all(|error| error.ends_with("no image")) {
        return Ok(None);
    }
    anyhow::bail!("no clipboard image command worked ({})", errors.join(", "))
}

pub fn copy(text: &str) -> Result<()> {
    if let Ok(command) = std::env::var("BATON_CLIPBOARD_COMMAND") {
        let command = command.trim();
        if !command.is_empty() {
            return run_command(command, &[], text);
        }
    }
    let candidates: &[(&str, &[&str])] = match std::env::consts::OS {
        "macos" => &[("pbcopy", &[])],
        "windows" => &[("clip", &[])],
        _ => &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ],
    };
    let mut errors = Vec::new();
    for (command, args) in candidates {
        match run_command(command, args, text) {
            Ok(()) => return Ok(()),
            Err(error) => errors.push(format!("{command}: {error}")),
        }
    }
    anyhow::bail!("no clipboard command worked ({})", errors.join(", "))
}

#[cfg(any(test, feature = "test-support"))]
pub static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R',
    ];

    fn image_script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("clipboard-image");
        std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// A just-written script can briefly fail exec with ETXTBSY on Linux when
    /// another test process forks between the write and the exec. Retry only
    /// that transient error so the test does not report a product failure.
    fn read_wsl_with_retry(target: &Path, powershell: &str) -> anyhow::Result<Option<PathBuf>> {
        for attempt in 0..5 {
            match read_wsl_image_with(target, powershell) {
                Ok(result) => return Ok(result),
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .and_then(std::io::Error::raw_os_error)
                        == Some(26)
                        && attempt < 4 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!()
    }

    fn with_command(command: &Path) -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_ENV_LOCK.lock().unwrap();
        std::env::set_var("BATON_CLIPBOARD_IMAGE_COMMAND", command);
        guard
    }

    fn clear_command() {
        std::env::remove_var("BATON_CLIPBOARD_IMAGE_COMMAND");
    }

    #[test]
    fn an_image_command_writes_a_staged_paste() {
        let home = tempfile::tempdir().unwrap();
        let fixture = home.path().join("fixture.png");
        std::fs::write(&fixture, PNG).unwrap();
        let script = image_script(home.path(), &format!("cp '{}' \"$1\"", fixture.display()));
        let _guard = with_command(&script);
        let path = read_image(home.path()).unwrap().unwrap();
        clear_command();
        assert!(path.starts_with(home.path().join("paste")), "{path:?}");
        assert_eq!(std::fs::read(&path).unwrap(), PNG);
    }

    #[test]
    fn a_command_that_writes_nothing_reads_as_none() {
        let home = tempfile::tempdir().unwrap();
        let script = image_script(home.path(), "true");
        let _guard = with_command(&script);
        assert!(read_image(home.path()).unwrap().is_none());
        clear_command();
    }

    #[test]
    fn a_non_png_file_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let script = image_script(home.path(), "printf 'text' > \"$1\"");
        let _guard = with_command(&script);
        let error = read_image(home.path()).unwrap_err().to_string();
        clear_command();
        assert!(error.contains("not a PNG"), "{error}");
    }

    #[test]
    fn pastes_older_than_a_week_are_removed() {
        let home = tempfile::tempdir().unwrap();
        let paste = home.path().join("paste");
        std::fs::create_dir_all(&paste).unwrap();
        let old = paste.join("clipboard-1.png");
        let fresh = paste.join("clipboard-2.png");
        let keep = paste.join("keep.png");
        let other = paste.join("notes.txt");
        for path in [&old, &fresh, &keep, &other] {
            std::fs::write(path, PNG).unwrap();
        }
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60))
            .unwrap();
        let script = image_script(home.path(), "true");
        let _guard = with_command(&script);
        assert!(read_image(home.path()).unwrap().is_none());
        clear_command();
        assert!(!old.exists(), "an old paste is removed");
        assert!(fresh.exists(), "a recent paste stays");
        assert!(keep.exists(), "a file outside the paste pattern stays");
        assert!(other.exists(), "a non-image file stays");
    }

    #[test]
    fn a_wsl_powershell_image_is_decoded_from_base64() {
        use base64::Engine;
        let home = tempfile::tempdir().unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(PNG);
        let script = image_script(home.path(), &format!("printf '%s\\n' '{encoded}'"));
        let target = home.path().join("wsl.png");
        let path = read_wsl_with_retry(&target, script.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), PNG);
    }

    #[test]
    fn a_wsl_powershell_without_an_image_reads_as_none() {
        let home = tempfile::tempdir().unwrap();
        let script = image_script(home.path(), "exit 3");
        let target = home.path().join("wsl.png");
        assert!(read_wsl_with_retry(&target, script.to_str().unwrap())
            .unwrap()
            .is_none());
    }

    #[test]
    fn wsl_detection_follows_the_environment() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("WSL_DISTRO_NAME");
        std::env::set_var("WSL_DISTRO_NAME", "Ubuntu");
        assert!(is_wsl());
        std::env::remove_var("WSL_DISTRO_NAME");
        if let Some(previous) = previous {
            std::env::set_var("WSL_DISTRO_NAME", previous);
        } else {
            assert!(
                !is_wsl()
                    || std::fs::read_to_string("/proc/version")
                        .map(|version| version.to_ascii_lowercase().contains("microsoft"))
                        .unwrap_or(false)
            );
        }
    }

    #[test]
    fn command_receives_the_text_on_stdin() {
        run_command("cat", &[], "clipboard probe").unwrap();
    }
}
