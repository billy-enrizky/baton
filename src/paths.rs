use std::path::PathBuf;

pub fn user_home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn baton_home() -> PathBuf {
    if let Ok(override_dir) = std::env::var("BATON_HOME") {
        let trimmed = override_dir.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".baton")
}

pub fn baton_db_path() -> PathBuf {
    baton_home().join("baton.sqlite")
}

pub fn claude_global_settings_dir() -> PathBuf {
    if let Ok(config_dir) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = config_dir.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude")
}

pub fn codex_global_home() -> PathBuf {
    codex_home_from(std::env::var("CODEX_HOME").ok().as_deref())
}

/// Codex uses a non-empty `CODEX_HOME` verbatim, so do not trim here or the
/// native profile files and the child would disagree on the directory.
fn codex_home_from(codex_home: Option<&str>) -> PathBuf {
    match codex_home.filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".codex"),
    }
}

pub fn openclaude_config_dir() -> PathBuf {
    if let Ok(config_dir) = std::env::var("OPENCLAUDE_CONFIG_DIR") {
        let trimmed = config_dir.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".openclaude")
}

pub fn hermes_home() -> PathBuf {
    if let Ok(home) = std::env::var("HERMES_HOME") {
        let trimmed = home.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".hermes")
}

/// Qwen Code's skills directory. `QWEN_CONFIG_DIR` names a config root,
/// `QWEN_CLI_HOME` an install root, and `QWEN_HOME` a user home. The first
/// non-empty override wins; a filesystem root, the user home, or an ancestor
/// of it is refused so an override cannot widen the scan.
pub fn qwen_code_skills_dir() -> PathBuf {
    let config = std::env::var("QWEN_CONFIG_DIR").ok();
    let cli = std::env::var("QWEN_CLI_HOME").ok();
    let qwen_home = std::env::var("QWEN_HOME").ok();
    qwen_code_skills_dir_from(
        &user_home(),
        config.as_deref(),
        cli.as_deref(),
        qwen_home.as_deref(),
    )
}

fn qwen_code_skills_dir_from(
    home: &std::path::Path,
    config: Option<&str>,
    cli: Option<&str>,
    qwen_home: Option<&str>,
) -> PathBuf {
    let fallback = home.join(".qwen").join("skills");
    for (value, suffix) in [
        (config, "skills"),
        (cli, ".qwen/skills"),
        (qwen_home, "skills"),
    ] {
        let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
            continue;
        };
        let root = PathBuf::from(value);
        if root == home || home.starts_with(&root) {
            return fallback;
        }
        return root.join(suffix);
    }
    fallback
}

pub fn dsh_home() -> PathBuf {
    if let Ok(home) = std::env::var("DSH_HOME") {
        let trimmed = home.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".dsh")
}

pub fn cursor_global_home() -> PathBuf {
    if let Ok(cursor_home) = std::env::var("CURSOR_HOME") {
        if !cursor_home.trim().is_empty() {
            return PathBuf::from(cursor_home);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cursor")
}

/// The Cursor IDE's global storage database, where `cursorAuth/*` keys live.
pub fn cursor_desktop_state_db() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let root = dirs::home_dir().map(|home| home.join("Library/Application Support/Cursor"));
    #[cfg(target_os = "windows")]
    let root = std::env::var("APPDATA")
        .ok()
        .map(PathBuf::from)
        .map(|app_data| app_data.join("Cursor"));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let root = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
        .map(|config| config.join("Cursor"));
    root.map(|root| root.join("User/globalStorage/state.vscdb"))
}

pub fn grok_global_home() -> PathBuf {
    if let Ok(grok_home) = std::env::var("GROK_HOME") {
        if !grok_home.trim().is_empty() {
            return PathBuf::from(grok_home);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".grok")
}

/// The user's Gemini home, where Antigravity CLI keeps history and transcripts.
pub fn gemini_global_home() -> PathBuf {
    if let Ok(gemini_home) = std::env::var("GEMINI_HOME") {
        let trimmed = gemini_home.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".gemini")
}

/// The XDG config home, falling back to `~/.config` when the variable is
/// unset or blank.
pub fn xdg_config_home() -> PathBuf {
    if let Ok(config_home) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = config_home.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
}

pub fn opencode_global_config_dir() -> PathBuf {
    xdg_config_home().join("opencode")
}

pub fn muse_global_config_dir() -> PathBuf {
    xdg_config_home().join("muse")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_home_uses_the_raw_non_empty_env_value() {
        assert_eq!(
            codex_home_from(Some(" /tmp/padded ")),
            PathBuf::from(" /tmp/padded "),
            "a non-empty CODEX_HOME is used verbatim, matching Codex"
        );
        assert_eq!(codex_home_from(Some("")), {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".codex")
        });
        assert_eq!(
            codex_home_from(None),
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".codex")
        );
    }

    #[test]
    fn qwen_code_skill_homes_follow_each_override_shape() {
        let home = PathBuf::from("/home/user");
        let fallback = home.join(".qwen").join("skills");
        assert_eq!(qwen_code_skills_dir_from(&home, None, None, None), fallback);
        assert_eq!(
            qwen_code_skills_dir_from(&home, Some("/opt/qwen"), None, None),
            PathBuf::from("/opt/qwen/skills")
        );
        assert_eq!(
            qwen_code_skills_dir_from(&home, None, Some("/opt/cli"), None),
            PathBuf::from("/opt/cli/.qwen/skills")
        );
        assert_eq!(
            qwen_code_skills_dir_from(&home, None, None, Some("/opt/qwen-home")),
            PathBuf::from("/opt/qwen-home/skills")
        );
        assert_eq!(
            qwen_code_skills_dir_from(&home, Some("  "), Some("/opt/cli"), None),
            PathBuf::from("/opt/cli/.qwen/skills"),
            "an empty override falls through to the next one"
        );
        assert_eq!(
            qwen_code_skills_dir_from(&home, Some("/"), None, None),
            fallback,
            "a filesystem root is refused"
        );
        assert_eq!(
            qwen_code_skills_dir_from(&home, None, None, Some("/home")),
            fallback,
            "an ancestor of home is refused"
        );
    }
}
