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
}
