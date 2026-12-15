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
    if let Ok(codex_home) = std::env::var("CODEX_HOME") {
        let trimmed = codex_home.trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codex")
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
