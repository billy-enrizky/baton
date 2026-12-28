use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

/// Links the user's global Antigravity MCP configuration into Baton's
/// isolated profile when the profile does not own one. A profile-owned file is
/// never replaced. Copy is used on platforms without file symlinks or when a
/// symlink cannot be created.
pub fn prepare(profile_dir: &Path) -> Result<()> {
    let Some(user_home) = dirs::home_dir() else {
        return Ok(());
    };
    prepare_at(profile_dir, &user_home, cfg!(unix))
}

/// Links the user's global instruction and configuration files into Baton's
/// isolated profile when the profile does not own one. A nonempty
/// profile-owned file is never replaced. Copy is used on platforms without
/// file symlinks or when a symlink cannot be created.
fn prepare_at(profile_dir: &Path, user_home: &Path, prefer_symlink: bool) -> Result<()> {
    prepare_files_at(profile_dir, user_home, prefer_symlink)?;
    prepare_dirs_at(profile_dir, user_home, prefer_symlink)
}

fn prepare_files_at(profile_dir: &Path, user_home: &Path, prefer_symlink: bool) -> Result<()> {
    for (relative, label) in [
        (&["AGENTS.md"][..], "AGENTS instructions"),
        (&["GEMINI.md"][..], "GEMINI instructions"),
        (&["config", "skills.json"][..], "skills config"),
        (&["config", "mcp_config.json"][..], "MCP config"),
    ] {
        prepare_file_at(profile_dir, user_home, relative, label, prefer_symlink)?;
    }
    Ok(())
}

fn prepare_file_at(
    profile_dir: &Path,
    user_home: &Path,
    relative: &[&str],
    label: &str,
    prefer_symlink: bool,
) -> Result<()> {
    let user = relative
        .iter()
        .fold(user_home.join(".gemini"), |path, part| path.join(part));
    let profile = relative
        .iter()
        .fold(profile_dir.to_path_buf(), |path, part| path.join(part));
    let user_meta = match fs::metadata(&user) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            remove_stale_link(&profile, &user)?;
            return Ok(());
        }
        Err(error) => return Err(error).context(format!("read Antigravity {label}")),
    };
    if !user_meta.is_file() {
        return Ok(());
    }
    let parent = profile
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Antigravity {label} has no parent"))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("create Antigravity {label} parent directory"))?;
    let profile_meta = match fs::symlink_metadata(&profile) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return install(&user, &profile, prefer_symlink, label)
        }
        Err(error) => return Err(error).context(format!("read Antigravity profile {label}")),
    };
    if profile_meta.file_type().is_symlink() {
        if points_to(&profile, &user) {
            return Ok(());
        }
        fs::remove_file(&profile)
            .with_context(|| format!("replace Antigravity {label} symlink"))?;
        return install(&user, &profile, prefer_symlink, label);
    }
    if !profile_meta.is_file() {
        return Ok(());
    }
    if profile_meta.len() > 0 {
        return Ok(());
    }
    fs::remove_file(&profile)
        .with_context(|| format!("remove empty Antigravity {label} placeholder"))?;
    install(&user, &profile, prefer_symlink, label)
}

/// Links the user's global rules and skills directories into the profile.
/// The harness creates empty folders of its own, so an empty placeholder is
/// replaced; a nonempty profile-owned folder is never changed.
fn prepare_dirs_at(profile_dir: &Path, user_home: &Path, prefer_symlink: bool) -> Result<()> {
    for (relative, label) in [
        (["config", "rules"], "rules"),
        (["config", "skills"], "skills"),
        (["antigravity-cli", "skills"], "CLI skills"),
    ] {
        prepare_dir_at(profile_dir, user_home, relative, label, prefer_symlink)?;
    }
    Ok(())
}

fn prepare_dir_at(
    profile_dir: &Path,
    user_home: &Path,
    relative: [&str; 2],
    label: &str,
    prefer_symlink: bool,
) -> Result<()> {
    let user = relative
        .iter()
        .fold(user_home.join(".gemini"), |path, part| path.join(part));
    let profile = relative
        .iter()
        .fold(profile_dir.to_path_buf(), |path, part| path.join(part));
    let user_meta = match fs::metadata(&user) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            remove_stale_dir_link(&profile, &user)?;
            return Ok(());
        }
        Err(error) => return Err(error).context(format!("read Antigravity {label} directory")),
    };
    if !user_meta.is_dir() {
        return Ok(());
    }
    let parent = profile
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Antigravity {label} directory has no parent"))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("create Antigravity {label} parent directory"))?;
    let profile_meta = match fs::symlink_metadata(&profile) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return install_dir(&user, &profile, prefer_symlink, label)
        }
        Err(error) => {
            return Err(error).context(format!("read Antigravity profile {label} directory"))
        }
    };
    if profile_meta.file_type().is_symlink() {
        if points_to(&profile, &user) {
            return Ok(());
        }
        remove_dir_link(&profile)?;
        return install_dir(&user, &profile, prefer_symlink, label);
    }
    if !profile_meta.is_dir() {
        return Ok(());
    }
    let populated = fs::read_dir(&profile)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(true);
    if populated {
        return Ok(());
    }
    fs::remove_dir(&profile)
        .with_context(|| format!("remove empty Antigravity {label} placeholder"))?;
    install_dir(&user, &profile, prefer_symlink, label)
}

fn remove_stale_dir_link(link: &Path, target: &Path) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(link) else {
        return Ok(());
    };
    if !meta.file_type().is_symlink() || !names(link, target) {
        return Ok(());
    }
    remove_dir_link(link)
}

fn remove_dir_link(link: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::remove_file(link).context("replace Antigravity directory symlink")?;
    #[cfg(not(unix))]
    fs::remove_dir(link).context("replace Antigravity directory link")?;
    Ok(())
}

fn install_dir(user: &Path, profile: &Path, prefer_symlink: bool, label: &str) -> Result<()> {
    if prefer_symlink && create_dir_symlink(user, profile).is_ok() {
        return Ok(());
    }
    copy_directory(user, profile, 0, label)
}

#[cfg(unix)]
fn create_dir_symlink(target: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link).context("link Antigravity directory")
}

#[cfg(not(unix))]
fn create_dir_symlink(_target: &Path, _link: &Path) -> Result<()> {
    anyhow::bail!("directory symlinks are not available")
}

fn copy_directory(source: &Path, target: &Path, depth: usize, label: &str) -> Result<()> {
    if depth > 8 {
        return Ok(());
    }
    fs::create_dir_all(target).with_context(|| format!("create Antigravity {label} directory"))?;
    for entry in
        fs::read_dir(source).with_context(|| format!("read Antigravity {label} directory"))?
    {
        let entry = entry.with_context(|| format!("read Antigravity {label} entry"))?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let Ok(meta) = fs::metadata(&from) else {
            continue;
        };
        if meta.is_dir() {
            copy_directory(&from, &to, depth + 1, label)?;
        } else if meta.is_file() {
            fs::copy(&from, &to).with_context(|| format!("copy Antigravity {label} file"))?;
        }
    }
    Ok(())
}

fn remove_stale_link(link: &Path, target: &Path) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(link) else {
        return Ok(());
    };
    if !meta.file_type().is_symlink() || !names(link, target) {
        return Ok(());
    }
    fs::remove_file(link).context("remove stale Antigravity MCP symlink")
}

fn names(link: &Path, target: &Path) -> bool {
    let Ok(named) = fs::read_link(link) else {
        return false;
    };
    let resolved = if named.is_absolute() {
        named
    } else {
        match link.parent() {
            Some(parent) => parent.join(named),
            None => return false,
        }
    };
    resolved == target
}

fn points_to(link: &Path, target: &Path) -> bool {
    let Ok(existing) = fs::canonicalize(link) else {
        return false;
    };
    let Ok(wanted) = fs::canonicalize(target) else {
        return false;
    };
    existing == wanted
}

fn install(user: &Path, profile: &Path, prefer_symlink: bool, label: &str) -> Result<()> {
    if prefer_symlink && create_symlink(user, profile).is_ok() {
        return Ok(());
    }
    copy_file(user, profile, label)
}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link).context("link Antigravity MCP configuration")
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _link: &Path) -> Result<()> {
    anyhow::bail!("file symlinks are not available")
}

fn copy_file(user: &Path, profile: &Path, label: &str) -> Result<()> {
    let parent = profile
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Antigravity {label} has no parent"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".antigravity.{}.{stamp}.tmp", std::process::id()));
    fs::copy(user, &temp).with_context(|| format!("copy Antigravity {label}"))?;
    if let Err(error) = fs::rename(&temp, profile) {
        let _ = fs::remove_file(&temp);
        return Err(error).context(format!("install Antigravity {label}"));
    }
    Ok(())
}

/// Runs Antigravity's own Google sign-in through its ACP `authenticate`
/// request. The ACP server opens the browser; the call returns when the login
/// completes, with the reported tier when the server names one.
pub fn login(home: &Path) -> Result<String> {
    login_with_binary(home, Path::new("agy"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpLoginOutcome {
    SignedIn(String),
    Cancelled,
    TimedOut,
    Failed(String),
}

pub fn login_with_binary(home: &Path, binary: &Path) -> Result<String> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match login_with_binary_observable(
        home,
        binary,
        &cancel,
        std::time::Duration::from_secs(300),
        &mut |_| {},
    ) {
        AcpLoginOutcome::SignedIn(summary) => Ok(summary),
        AcpLoginOutcome::Cancelled => anyhow::bail!("Antigravity login cancelled"),
        AcpLoginOutcome::TimedOut => {
            anyhow::bail!("Antigravity did not answer the login request in time")
        }
        AcpLoginOutcome::Failed(message) => anyhow::bail!("{message}"),
    }
}

/// Runs Antigravity's ACP Google sign-in and reports each stdout line to
/// `on_line` while polling for cancel and the deadline.
pub fn login_with_binary_observable(
    home: &Path,
    binary: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    timeout: std::time::Duration,
    on_line: &mut dyn FnMut(&str),
) -> AcpLoginOutcome {
    use std::io::Write as _;
    use std::time::{Duration, Instant};

    let profile = home.join("antigravity").join("gemini");
    if let Err(error) = fs::create_dir_all(&profile) {
        return AcpLoginOutcome::Failed(format!("cannot create Antigravity profile: {error}"));
    }
    let _ = prepare(&profile);
    let mut command = std::process::Command::new(binary);
    command
        .args(["acp", "--gemini-dir"])
        .arg(&profile)
        .args(["--app-data-dir", "antigravity-acp"]);
    command
        .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
        .env("GEMINI_HOME", &profile)
        // A subscription sign-in must not borrow an API key from the shell.
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child =
        match crate::git_workflow::ContainedChild::spawn(&mut command, "Antigravity login") {
            Ok(child) => child,
            Err(error) => {
                return AcpLoginOutcome::Failed(format!(
                    "start `agy acp` for Antigravity login; install Antigravity or put agy on PATH: {error}"
                ))
            }
        };
    let Some(stdout) = child.take_stdout() else {
        child.kill_tree();
        return AcpLoginOutcome::Failed("Antigravity stdout was not captured".to_string());
    };
    let Some(mut stdin) = child.take_stdin() else {
        child.kill_tree();
        return AcpLoginOutcome::Failed("Antigravity stdin was not captured".to_string());
    };
    let (sender, receiver) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let mut send = |value: serde_json::Value| -> std::result::Result<(), String> {
        writeln!(stdin, "{value}")
            .and_then(|_| stdin.flush())
            .map_err(|error| format!("write Antigravity request: {error}"))
    };
    let started = Instant::now();
    let outcome = (|| -> AcpLoginOutcome {
        if let Err(error) = send(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 2,
                "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "baton", "version": env!("CARGO_PKG_VERSION") }
            }
        })) {
            return AcpLoginOutcome::Failed(error);
        }
        match wait_for_response_observable(
            &receiver,
            1,
            started + Duration::from_secs(20).min(timeout),
            cancel,
            &mut child,
            on_line,
        ) {
            WaitOutcome::Response(_) => {}
            WaitOutcome::Cancelled => return AcpLoginOutcome::Cancelled,
            WaitOutcome::TimedOut => {
                return AcpLoginOutcome::Failed(
                    "Antigravity did not answer the login request in time".to_string(),
                )
            }
            WaitOutcome::Failed(message) => return AcpLoginOutcome::Failed(message),
        }
        if let Err(error) = send(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "authenticate",
            "params": { "methodId": "oauth-personal" }
        })) {
            return AcpLoginOutcome::Failed(error);
        }
        match wait_for_response_observable(
            &receiver,
            2,
            started + timeout,
            cancel,
            &mut child,
            on_line,
        ) {
            WaitOutcome::Response(response) => {
                let tier = response
                    .pointer("/result/_meta/antigravity/tier/name")
                    .and_then(|value| value.as_str());
                AcpLoginOutcome::SignedIn(match tier {
                    Some(name) => format!(
                        "Antigravity login finished ({})",
                        crate::sanitize::sanitize_terminal_text(name)
                    ),
                    None => "Antigravity login finished".to_string(),
                })
            }
            WaitOutcome::Cancelled => AcpLoginOutcome::Cancelled,
            WaitOutcome::TimedOut => AcpLoginOutcome::TimedOut,
            WaitOutcome::Failed(message) => AcpLoginOutcome::Failed(message),
        }
    })();
    child.kill_tree();
    outcome
}

enum WaitOutcome {
    Response(serde_json::Value),
    Cancelled,
    TimedOut,
    Failed(String),
}

fn wait_for_response_observable(
    receiver: &std::sync::mpsc::Receiver<String>,
    id: i64,
    deadline: std::time::Instant,
    cancel: &std::sync::atomic::AtomicBool,
    child: &mut crate::git_workflow::ContainedChild,
    on_line: &mut dyn FnMut(&str),
) -> WaitOutcome {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return WaitOutcome::Cancelled;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return WaitOutcome::TimedOut;
        }
        let wait = (deadline - now).min(Duration::from_millis(100));
        match receiver.recv_timeout(wait) {
            Ok(line) => {
                on_line(&line);
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                if value.get("id").and_then(serde_json::Value::as_i64) != Some(id) {
                    continue;
                }
                if let Some(error) = value.get("error") {
                    return WaitOutcome::Failed(format!("Antigravity login failed: {error}"));
                }
                return WaitOutcome::Response(value);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(_)) = child.try_wait() {
                    return WaitOutcome::Failed(
                        "Antigravity closed before answering the login request".to_string(),
                    );
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return WaitOutcome::Failed(
                    "Antigravity closed before answering the login request".to_string(),
                );
            }
        }
    }
}

/// Removes the isolated Antigravity sign-in. Only the OAuth token files are
/// removed; the profile directory and any linked MCP configuration stay. A
/// symlink or directory at a token path is refused instead of followed.
pub fn logout(home: &Path) -> Result<String> {
    let profile = home.join("antigravity").join("gemini");
    let paths = [
        profile
            .join("antigravity-acp")
            .join("antigravity-oauth-token"),
        profile
            .join("usage-home")
            .join(".gemini")
            .join("antigravity-cli")
            .join("antigravity-oauth-token"),
    ];
    let mut removed = false;
    for path in paths {
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).context("read Antigravity sign-in token");
            }
        };
        if meta.file_type().is_symlink() {
            anyhow::bail!(
                "refusing to remove a symlinked Antigravity token at {}",
                path.display()
            );
        }
        if !meta.file_type().is_file() {
            anyhow::bail!(
                "refusing to remove a non-file Antigravity token at {}",
                path.display()
            );
        }
        fs::remove_file(&path).context("remove Antigravity sign-in token")?;
        removed = true;
    }
    Ok(if removed {
        "Antigravity signed out".to_string()
    } else {
        "no stored Antigravity sign-in".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn paths() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, PathBuf) {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let user = user_home.path().join(".gemini/config/mcp_config.json");
        let profile = baton_home.path().to_path_buf();
        fs::create_dir_all(user.parent().unwrap()).unwrap();
        fs::write(&user, r#"{"mcpServers":{"demo":{"command":"demo"}}}"#).unwrap();
        (user_home, baton_home, user, profile)
    }

    #[cfg(unix)]
    #[test]
    fn links_user_mcp_config_when_profile_placeholder_is_empty() {
        let (user_home, baton_home, user, profile) = paths();
        let target = profile.join("config/mcp_config.json");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, "").unwrap();

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert_eq!(
            fs::canonicalize(fs::read_link(&target).unwrap()).unwrap(),
            fs::canonicalize(user).unwrap()
        );
        assert!(baton_home.path().exists());
    }

    #[test]
    fn keeps_a_profile_owned_mcp_config() {
        let (user_home, _baton_home, _user, profile) = paths();
        let target = profile.join("config/mcp_config.json");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, "profile-owned").unwrap();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(fs::read_to_string(target).unwrap(), "profile-owned");
    }

    #[test]
    fn copies_user_mcp_config_when_symlinks_are_disabled() {
        let (user_home, _baton_home, user, profile) = paths();
        fs::create_dir_all(profile.join("config")).unwrap();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(
            fs::read_to_string(profile.join("config/mcp_config.json")).unwrap(),
            fs::read_to_string(user).unwrap()
        );
    }

    #[test]
    fn does_nothing_when_user_mcp_config_is_missing() {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let profile = baton_home.path().to_path_buf();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert!(!profile.join("config/mcp_config.json").exists());
    }

    #[test]
    fn leaves_a_directory_at_the_profile_path() {
        let (user_home, _baton_home, _user, profile) = paths();
        let target = profile.join("config/mcp_config.json");
        fs::create_dir_all(&target).unwrap();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert!(target.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn removes_a_dangling_link_when_the_user_config_disappears() {
        let (user_home, _baton_home, user, profile) = paths();
        let target = profile.join("config/mcp_config.json");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&user, &target).unwrap();
        fs::remove_file(&user).unwrap();

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert!(!target.exists());
        assert!(fs::symlink_metadata(&target).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn replaces_a_wrong_profile_symlink() {
        let (user_home, _baton_home, user, profile) = paths();
        let target = profile.join("config/mcp_config.json");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let wrong = profile.join("wrong.json");
        fs::write(&wrong, "wrong").unwrap();
        std::os::unix::fs::symlink(&wrong, &target).unwrap();

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert_eq!(
            fs::canonicalize(fs::read_link(&target).unwrap()).unwrap(),
            fs::canonicalize(user).unwrap()
        );
    }

    fn global_files() -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let profile = baton_home.path().to_path_buf();
        fs::create_dir_all(user_home.path().join(".gemini/config")).unwrap();
        fs::write(user_home.path().join(".gemini/AGENTS.md"), "agents").unwrap();
        fs::write(user_home.path().join(".gemini/GEMINI.md"), "gemini").unwrap();
        fs::write(
            user_home.path().join(".gemini/config/skills.json"),
            r#"{"skills":[]}"#,
        )
        .unwrap();
        (user_home, baton_home, profile)
    }

    #[cfg(unix)]
    #[test]
    fn links_the_global_instruction_and_skills_config_files() {
        let (user_home, _baton_home, profile) = global_files();

        prepare_at(&profile, user_home.path(), true).unwrap();

        for name in ["AGENTS.md", "GEMINI.md", "config/skills.json"] {
            let link = profile.join(name);
            let target = user_home.path().join(".gemini").join(name);
            assert_eq!(
                fs::canonicalize(&link).unwrap(),
                fs::canonicalize(&target).unwrap(),
                "{name}"
            );
        }
    }

    #[test]
    fn copies_the_global_instruction_files_when_symlinks_are_disabled() {
        let (user_home, _baton_home, profile) = global_files();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(
            fs::read_to_string(profile.join("AGENTS.md")).unwrap(),
            "agents"
        );
        assert_eq!(
            fs::read_to_string(profile.join("GEMINI.md")).unwrap(),
            "gemini"
        );
        assert_eq!(
            fs::read_to_string(profile.join("config/skills.json")).unwrap(),
            r#"{"skills":[]}"#
        );
    }

    #[test]
    fn keeps_a_profile_owned_instruction_file() {
        let (user_home, _baton_home, profile) = global_files();
        fs::write(profile.join("GEMINI.md"), "profile gemini").unwrap();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(
            fs::read_to_string(profile.join("GEMINI.md")).unwrap(),
            "profile gemini"
        );
        assert_eq!(
            fs::read_to_string(profile.join("AGENTS.md")).unwrap(),
            "agents"
        );
    }

    fn rules_paths() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, PathBuf) {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let user = user_home.path().join(".gemini/config/rules");
        let profile = baton_home.path().to_path_buf();
        fs::create_dir_all(&user).unwrap();
        fs::write(user.join("style.md"), "no em dashes").unwrap();
        (user_home, baton_home, user, profile)
    }

    #[cfg(unix)]
    #[test]
    fn links_user_rules_when_profile_has_no_rules() {
        let (user_home, _baton_home, user, profile) = rules_paths();
        let target = profile.join("config/rules");

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert_eq!(
            fs::canonicalize(fs::read_link(&target).unwrap()).unwrap(),
            fs::canonicalize(user).unwrap()
        );
    }

    #[test]
    fn keeps_a_profile_owned_rules_directory() {
        let (user_home, _baton_home, _user, profile) = rules_paths();
        let target = profile.join("config/rules");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("own.md"), "profile rule").unwrap();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(
            fs::read_to_string(target.join("own.md")).unwrap(),
            "profile rule"
        );
        assert!(!target.join("style.md").exists());
    }

    #[test]
    fn copies_user_rules_when_symlinks_are_disabled() {
        let (user_home, _baton_home, _user, profile) = rules_paths();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(
            fs::read_to_string(profile.join("config/rules/style.md")).unwrap(),
            "no em dashes"
        );
    }

    #[cfg(unix)]
    #[test]
    fn replaces_an_empty_rules_placeholder() {
        let (user_home, _baton_home, user, profile) = rules_paths();
        let target = profile.join("config/rules");
        fs::create_dir_all(&target).unwrap();

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert_eq!(
            fs::canonicalize(fs::read_link(&target).unwrap()).unwrap(),
            fs::canonicalize(user).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn removes_a_dangling_rules_link_when_the_user_rules_disappear() {
        let (user_home, _baton_home, user, profile) = rules_paths();
        let target = profile.join("config/rules");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&user, &target).unwrap();
        fs::remove_file(user.join("style.md")).unwrap();
        fs::remove_dir(&user).unwrap();

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert!(fs::symlink_metadata(&target).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_user_skills_and_cli_skills() {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let profile = baton_home.path().to_path_buf();
        let config_skills = user_home.path().join(".gemini/config/skills");
        let cli_skills = user_home.path().join(".gemini/antigravity-cli/skills");
        fs::create_dir_all(&config_skills).unwrap();
        fs::create_dir_all(&cli_skills).unwrap();
        fs::write(config_skills.join("one.md"), "one").unwrap();
        fs::write(cli_skills.join("two.md"), "two").unwrap();

        prepare_at(&profile, user_home.path(), true).unwrap();

        assert_eq!(
            fs::canonicalize(profile.join("config/skills")).unwrap(),
            fs::canonicalize(&config_skills).unwrap()
        );
        assert_eq!(
            fs::canonicalize(profile.join("antigravity-cli/skills")).unwrap(),
            fs::canonicalize(&cli_skills).unwrap()
        );
    }

    #[test]
    fn keeps_a_profile_owned_skills_directory_and_copies_the_cli_skills() {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let profile = baton_home.path().to_path_buf();
        let config_skills = user_home.path().join(".gemini/config/skills");
        let cli_skills = user_home.path().join(".gemini/antigravity-cli/skills");
        fs::create_dir_all(&config_skills).unwrap();
        fs::create_dir_all(&cli_skills).unwrap();
        fs::write(config_skills.join("global.md"), "global").unwrap();
        fs::write(cli_skills.join("cli.md"), "cli").unwrap();
        let owned = profile.join("config/skills");
        fs::create_dir_all(&owned).unwrap();
        fs::write(owned.join("owned.md"), "owned").unwrap();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert_eq!(fs::read_to_string(owned.join("owned.md")).unwrap(), "owned");
        assert!(!owned.join("global.md").exists());
        assert_eq!(
            fs::read_to_string(profile.join("antigravity-cli/skills/cli.md")).unwrap(),
            "cli"
        );
    }

    #[test]
    fn does_nothing_when_user_rules_are_missing() {
        let user_home = tempdir().unwrap();
        let baton_home = tempdir().unwrap();
        let profile = baton_home.path().to_path_buf();

        prepare_at(&profile, user_home.path(), false).unwrap();

        assert!(!profile.join("config/rules").exists());
    }

    #[test]
    fn logout_removes_the_isolated_tokens() {
        let home = tempdir().unwrap();
        let profile = home.path().join("antigravity").join("gemini");
        let acp = profile.join("antigravity-acp");
        let usage = profile
            .join("usage-home")
            .join(".gemini")
            .join("antigravity-cli");
        fs::create_dir_all(&acp).unwrap();
        fs::create_dir_all(&usage).unwrap();
        fs::write(acp.join("antigravity-oauth-token"), "acp").unwrap();
        fs::write(usage.join("antigravity-oauth-token"), "usage").unwrap();

        let summary = logout(home.path()).unwrap();

        assert_eq!(summary, "Antigravity signed out");
        assert!(!acp.join("antigravity-oauth-token").exists());
        assert!(!usage.join("antigravity-oauth-token").exists());
        assert!(profile.exists());
    }

    #[test]
    fn logout_is_idempotent_without_a_token() {
        let home = tempdir().unwrap();

        let summary = logout(home.path()).unwrap();

        assert_eq!(summary, "no stored Antigravity sign-in");
    }

    #[cfg(unix)]
    #[test]
    fn logout_refuses_a_symlinked_token() {
        let home = tempdir().unwrap();
        let profile = home.path().join("antigravity").join("gemini");
        let acp = profile.join("antigravity-acp");
        fs::create_dir_all(&acp).unwrap();
        let target = home.path().join("outside-token");
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, acp.join("antigravity-oauth-token")).unwrap();

        let error = logout(home.path()).unwrap_err();

        assert!(error.to_string().contains("symlinked"), "{error}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    }

    #[cfg(unix)]
    fn fake_agy(script: &str) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let binary = dir.path().join("agy");
        let staging = dir.path().join("agy.staging");
        fs::write(&staging, script).unwrap();
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o755)).unwrap();
        // Rename so a concurrently forked child cannot inherit a write
        // descriptor for the inode this test executes (ETXTBSY on Linux).
        fs::rename(&staging, &binary).unwrap();
        (dir, binary)
    }

    #[cfg(unix)]
    #[test]
    fn login_answers_the_acp_authenticate_request() {
        let home = tempdir().unwrap();
        let (_bin_home, binary) = fake_agy(
            "#!/bin/sh\nread -r init\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\nread -r auth\necho '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"_meta\":{\"antigravity\":{\"tier\":{\"name\":\"Google AI Pro\"}}}}}'\n",
        );

        let summary = login_with_binary(home.path(), &binary).unwrap();

        assert_eq!(summary, "Antigravity login finished (Google AI Pro)");
    }

    #[cfg(unix)]
    #[test]
    fn login_sanitizes_the_reported_tier_name() {
        let home = tempdir().unwrap();
        let (_bin_home, binary) = fake_agy(
            "#!/bin/sh\nread -r init\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\nread -r auth\necho '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"_meta\":{\"antigravity\":{\"tier\":{\"name\":\"Google \\u001b[31mAI Pro\"}}}}}'\n",
        );

        let summary = login_with_binary(home.path(), &binary).unwrap();

        assert!(!summary.contains('\u{1b}'), "{summary:?}");
        assert!(summary.contains("Google"), "{summary:?}");
        assert!(summary.contains("AI Pro"), "{summary:?}");
    }

    #[cfg(unix)]
    #[test]
    fn login_reports_an_acp_error() {
        let home = tempdir().unwrap();
        let (_bin_home, binary) = fake_agy(
            "#!/bin/sh\nread -r init\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\nread -r auth\necho '{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-32000,\"message\":\"canceled\"}}'\n",
        );

        let error = login_with_binary(home.path(), &binary).unwrap_err();

        assert!(error.to_string().contains("canceled"), "{error}");
    }
}
