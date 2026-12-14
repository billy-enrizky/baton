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

fn prepare_at(profile_dir: &Path, user_home: &Path, prefer_symlink: bool) -> Result<()> {
    prepare_mcp_at(profile_dir, user_home, prefer_symlink)?;
    prepare_rules_at(profile_dir, user_home, prefer_symlink)
}

fn prepare_mcp_at(profile_dir: &Path, user_home: &Path, prefer_symlink: bool) -> Result<()> {
    let user = user_home.join(".gemini").join("config").join("mcp_config.json");
    let profile = profile_dir.join("config").join("mcp_config.json");
    let user_meta = match fs::metadata(&user) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            remove_stale_link(&profile, &user)?;
            return Ok(());
        }
        Err(error) => return Err(error).context("read Antigravity MCP configuration"),
    };
    if !user_meta.is_file() {
        return Ok(());
    }

    let config_dir = profile_dir.join("config");
    fs::create_dir_all(&config_dir).context("create Antigravity profile config directory")?;
    let profile_meta = match fs::symlink_metadata(&profile) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return install(&user, &profile, prefer_symlink)
        }
        Err(error) => return Err(error).context("read Antigravity profile MCP configuration"),
    };

    if profile_meta.file_type().is_symlink() {
        if points_to(&profile, &user) {
            return Ok(());
        }
        fs::remove_file(&profile).context("replace Antigravity profile MCP symlink")?;
        return install(&user, &profile, prefer_symlink);
    }
    if !profile_meta.is_file() {
        return Ok(());
    }
    if profile_meta.len() > 0 {
        return Ok(());
    }
    fs::remove_file(&profile).context("remove empty Antigravity MCP placeholder")?;
    install(&user, &profile, prefer_symlink)
}

/// Links the user's global rules directory into the profile. The harness
/// creates an empty folder of its own, so an empty placeholder is replaced; a
/// nonempty profile-owned folder is never changed.
fn prepare_rules_at(profile_dir: &Path, user_home: &Path, prefer_symlink: bool) -> Result<()> {
    let user = user_home.join(".gemini").join("config").join("rules");
    let profile = profile_dir.join("config").join("rules");
    let user_meta = match fs::metadata(&user) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            remove_stale_dir_link(&profile, &user)?;
            return Ok(());
        }
        Err(error) => return Err(error).context("read Antigravity rules directory"),
    };
    if !user_meta.is_dir() {
        return Ok(());
    }
    let config_dir = profile_dir.join("config");
    fs::create_dir_all(&config_dir).context("create Antigravity profile config directory")?;
    let profile_meta = match fs::symlink_metadata(&profile) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return install_dir(&user, &profile, prefer_symlink)
        }
        Err(error) => return Err(error).context("read Antigravity profile rules directory"),
    };
    if profile_meta.file_type().is_symlink() {
        if points_to(&profile, &user) {
            return Ok(());
        }
        remove_dir_link(&profile)?;
        return install_dir(&user, &profile, prefer_symlink);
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
    fs::remove_dir(&profile).context("remove empty Antigravity rules placeholder")?;
    install_dir(&user, &profile, prefer_symlink)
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
    fs::remove_file(link).context("replace Antigravity rules symlink")?;
    #[cfg(not(unix))]
    fs::remove_dir(link).context("replace Antigravity rules link")?;
    Ok(())
}

fn install_dir(user: &Path, profile: &Path, prefer_symlink: bool) -> Result<()> {
    if prefer_symlink && create_dir_symlink(user, profile).is_ok() {
        return Ok(());
    }
    copy_directory(user, profile, 0)
}

#[cfg(unix)]
fn create_dir_symlink(target: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link).context("link Antigravity rules directory")
}

#[cfg(not(unix))]
fn create_dir_symlink(_target: &Path, _link: &Path) -> Result<()> {
    anyhow::bail!("directory symlinks are not available")
}

fn copy_directory(source: &Path, target: &Path, depth: usize) -> Result<()> {
    if depth > 8 {
        return Ok(());
    }
    fs::create_dir_all(target).context("create Antigravity rules directory")?;
    for entry in fs::read_dir(source).context("read Antigravity rules directory")? {
        let entry = entry.context("read Antigravity rules entry")?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let Ok(meta) = fs::metadata(&from) else {
            continue;
        };
        if meta.is_dir() {
            copy_directory(&from, &to, depth + 1)?;
        } else if meta.is_file() {
            fs::copy(&from, &to).context("copy Antigravity rules file")?;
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

fn install(user: &Path, profile: &Path, prefer_symlink: bool) -> Result<()> {
    if prefer_symlink && create_symlink(user, profile).is_ok() {
        return Ok(());
    }
    copy_file(user, profile)
}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link).context("link Antigravity MCP configuration")
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _link: &Path) -> Result<()> {
    anyhow::bail!("file symlinks are not available")
}

fn copy_file(user: &Path, profile: &Path) -> Result<()> {
    let parent = profile
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Antigravity MCP configuration has no parent"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".mcp_config.{}.{stamp}.tmp", std::process::id()));
    fs::copy(user, &temp).context("copy Antigravity MCP configuration")?;
    if let Err(error) = fs::rename(&temp, profile) {
        let _ = fs::remove_file(&temp);
        return Err(error).context("install Antigravity MCP configuration");
    }
    Ok(())
}

/// Runs Antigravity's own Google sign-in through its ACP `authenticate`
/// request. The ACP server opens the browser; the call returns when the login
/// completes, with the reported tier when the server names one.
pub fn login(home: &Path) -> Result<String> {
    login_with_binary(home, Path::new("agy"))
}

pub fn login_with_binary(home: &Path, binary: &Path) -> Result<String> {
    let profile = home.join("antigravity").join("gemini");
    fs::create_dir_all(&profile).context("create Antigravity profile")?;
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
    let mut child = command
        .spawn()
        .context("start `agy acp` for Antigravity login; install Antigravity or put agy on PATH")?;
    let stdout = child.stdout.take().context("Antigravity stdout")?;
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
    let mut stdin = child.stdin.take().context("Antigravity stdin")?;
    let mut send = |value: serde_json::Value| -> Result<()> {
        use std::io::Write;
        writeln!(stdin, "{value}").context("write Antigravity request")?;
        stdin.flush().context("flush Antigravity request")?;
        Ok(())
    };
    let initialized = send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 2,
            "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "baton", "version": env!("CARGO_PKG_VERSION") }
        }
    }));
    let result = (|| -> Result<String> {
        initialized?;
        wait_for_response(&receiver, 1, std::time::Duration::from_secs(20))?;
        send(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "authenticate",
            "params": { "methodId": "oauth-personal" }
        }))?;
        let response = wait_for_response(&receiver, 2, std::time::Duration::from_secs(300))?;
        let tier = response
            .pointer("/result/_meta/antigravity/tier/name")
            .and_then(|value| value.as_str());
        Ok(match tier {
            Some(name) => format!(
                "Antigravity login finished ({})",
                crate::sanitize::sanitize_terminal_text(name)
            ),
            None => "Antigravity login finished".to_string(),
        })
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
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

fn wait_for_response(
    receiver: &std::sync::mpsc::Receiver<String>,
    id: i64,
    timeout: std::time::Duration,
) -> Result<serde_json::Value> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!("Antigravity did not answer the login request in time");
        }
        let line = match receiver.recv_timeout(remaining) {
            Ok(line) => line,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                anyhow::bail!("Antigravity did not answer the login request in time")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("Antigravity closed before answering the login request")
            }
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if value.get("id").and_then(|value| value.as_i64()) != Some(id) {
            continue;
        }
        if let Some(error) = value.get("error") {
            anyhow::bail!("Antigravity login failed: {error}");
        }
        return Ok(value);
    }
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
