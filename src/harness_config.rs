use base64::Engine as _;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::types::{AuthMode, PermissionMode, ProviderId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigDiagnostic {
    pub source: String,
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct HarnessProviderConfig {
    pub model: Option<String>,
    pub auth_mode: Option<AuthMode>,
    pub api_key: Option<String>,
    pub api_key_env_name: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub model_provider: Option<String>,
}

const SETTINGS_MAX_BYTES: u64 = 1024 * 1024;

enum JsonLayer {
    Missing,
    Unsafe,
    Invalid,
    Value(Value),
}

#[cfg(unix)]
fn settings_owner_allowed(uid: u32, effective_uid: u32, allow_root: bool) -> bool {
    uid == effective_uid || (allow_root && uid == 0)
}

/// The Windows counterpart of `settings_owner_allowed`. An elevated
/// administrator creates files owned by BUILTIN\Administrators, and a
/// machine-scoped installer leaves a managed file owned by SYSTEM or
/// TrustedInstaller; every other owner must be the current user.
#[cfg(any(windows, test))]
fn windows_settings_owner_allowed(owner_sid: &str, user_sid: &str, allow_root: bool) -> bool {
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    const SYSTEM: &str = "S-1-5-18";
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    owner_sid == user_sid
        || owner_sid == ADMINISTRATORS
        || (allow_root && (owner_sid == SYSTEM || owner_sid == TRUSTED_INSTALLER))
}

#[cfg(windows)]
fn windows_settings_file_owner_allowed(path: &Path, allow_root: bool) -> bool {
    let Some(owner) = windows_file_owner_sid(path) else {
        return false;
    };
    let Some(user) = windows_current_user_sid() else {
        return false;
    };
    windows_settings_owner_allowed(&owner, &user, allow_root)
}

#[cfg(windows)]
fn windows_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn windows_file_owner_sid(path: &Path) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    let wide = windows_wide(path);
    let mut owner: PSID = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let result = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if result != 0 || owner.is_null() {
        return None;
    }
    let sid = windows_sid_to_string(owner);
    unsafe { LocalFree(descriptor) };
    sid
}

#[cfg(windows)]
fn windows_current_user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    let sid = if needed == 0 {
        None
    } else {
        let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buffer = vec![0usize; words];
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        if ok == 0 {
            None
        } else {
            let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
            windows_sid_to_string(user.User.Sid)
        }
    };
    unsafe { CloseHandle(token) };
    sid
}

#[cfg(windows)]
fn windows_sid_to_string(sid: windows_sys::Win32::Security::PSID) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
        return None;
    }
    let mut length = 0usize;
    unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
    }
    let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    unsafe { LocalFree(text.cast()) };
    Some(value)
}

fn read_settings_file(path: &Path, allow_root: bool) -> Result<String, JsonLayer> {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Err(JsonLayer::Missing);
    };
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > SETTINGS_MAX_BYTES
    {
        return Err(JsonLayer::Unsafe);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let effective_uid = unsafe { libc::geteuid() };
        if !settings_owner_allowed(metadata.uid(), effective_uid, allow_root) {
            return Err(JsonLayer::Unsafe);
        }
    }
    #[cfg(windows)]
    if !windows_settings_file_owner_allowed(path, allow_root) {
        return Err(JsonLayer::Unsafe);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = allow_root;
    crate::text_input::read(path).map_err(|_| JsonLayer::Invalid)
}

fn read_json_layer(path: &Path, allow_root: bool) -> JsonLayer {
    let contents = match read_settings_file(path, allow_root) {
        Ok(contents) => contents,
        Err(layer) => return layer,
    };
    match serde_json::from_str(&contents) {
        Ok(value) => JsonLayer::Value(value),
        Err(_) => JsonLayer::Invalid,
    }
}

/// Reads a hand-edited settings file that tolerates comments and trailing
/// commas, keeping the same file safety checks as the strict JSON reader.
pub(crate) fn read_lenient_json(path: &Path, allow_root: bool) -> Option<Value> {
    let contents = read_settings_file(path, allow_root).ok()?;
    parse_jsonc(&contents)
}

fn read_json_if_exists(path: &Path) -> Option<Value> {
    match read_json_layer(path, false) {
        JsonLayer::Value(value) => Some(value),
        JsonLayer::Missing | JsonLayer::Unsafe | JsonLayer::Invalid => None,
    }
}

enum TomlLayer {
    Missing,
    Unsafe,
    Invalid,
}

fn read_toml_layer(path: &Path) -> Result<toml::Value, TomlLayer> {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Err(TomlLayer::Missing);
    };
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > SETTINGS_MAX_BYTES
    {
        return Err(TomlLayer::Unsafe);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let effective_uid = unsafe { libc::geteuid() };
        if !settings_owner_allowed(metadata.uid(), effective_uid, false) {
            return Err(TomlLayer::Unsafe);
        }
    }
    #[cfg(windows)]
    if !windows_settings_file_owner_allowed(path, false) {
        return Err(TomlLayer::Unsafe);
    }
    let Ok(contents) = crate::text_input::read(path) else {
        return Err(TomlLayer::Invalid);
    };
    toml::from_str::<toml::Table>(&contents)
        .map(toml::Value::Table)
        .map_err(|_| TomlLayer::Invalid)
}

fn read_toml_if_exists(path: &Path) -> Option<toml::Value> {
    read_toml_layer(path).ok()
}

fn claude_permission_mode_map(value: &str) -> Option<PermissionMode> {
    match value {
        "default" => Some(PermissionMode::Default),
        "acceptEdits" => Some(PermissionMode::AcceptEdits),
        "plan" => Some(PermissionMode::Plan),
        "bypassPermissions" | "dangerously-skip-permissions" => {
            Some(PermissionMode::BypassPermissions)
        }
        "dontAsk" => Some(PermissionMode::AcceptEdits),
        _ => None,
    }
}

fn codex_approval_policy_map(value: &str) -> Option<PermissionMode> {
    match value {
        "untrusted" | "on-request" => Some(PermissionMode::Default),
        "on-failure" => Some(PermissionMode::AcceptEdits),
        "never" => Some(PermissionMode::BypassPermissions),
        _ => None,
    }
}

pub fn read_claude_harness_config(
    global_dir: &Path,
    project_root: Option<&Path>,
) -> HarnessProviderConfig {
    let layers = claude_settings_layers(global_dir, project_root);
    if layers.is_empty() {
        return HarnessProviderConfig::default();
    }

    let mut merged: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut merged_env: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut default_mode: Option<String> = None;
    for layer in &layers {
        if let Value::Object(map) = layer {
            for (key, value) in map {
                merged.insert(key.clone(), value.clone());
            }
            if let Some(Value::Object(env)) = map.get("env") {
                for (key, value) in env {
                    merged_env.insert(key.clone(), value.clone());
                }
            }
            if let Some(Value::Object(permissions)) = map.get("permissions") {
                if let Some(Value::String(mode)) = permissions.get("defaultMode") {
                    if !mode.is_empty() {
                        default_mode = Some(mode.clone());
                    }
                }
            }
        }
    }

    let env_model = merged_env
        .get("ANTHROPIC_MODEL")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let settings_model = merged
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let api_key = merged_env
        .get("ANTHROPIC_API_KEY")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    HarnessProviderConfig {
        model: env_model.or(settings_model),
        auth_mode: if api_key.is_some() {
            Some(AuthMode::Api)
        } else {
            None
        },
        api_key,
        api_key_env_name: None,
        permission_mode: default_mode.as_deref().and_then(claude_permission_mode_map),
        model_provider: None,
    }
}

fn claude_settings_layers(global_dir: &Path, project_root: Option<&Path>) -> Vec<Value> {
    let mut layers = Vec::new();
    if let Some(value) = read_json_if_exists(&global_dir.join("settings.json")) {
        layers.push(value);
    }
    if let Some(root) = project_root {
        if let Some(value) = read_json_if_exists(&root.join(".claude").join("settings.json")) {
            layers.push(value);
        }
        if let Some(value) = read_json_if_exists(&root.join(".claude").join("settings.local.json"))
        {
            layers.push(value);
        }
    }
    layers
}

/// The platform's managed policy settings file, when it defines one.
pub fn claude_managed_settings_path() -> Option<PathBuf> {
    claude_managed_settings_path_for(std::env::consts::OS)
}

fn claude_managed_settings_path_for(target_os: &str) -> Option<PathBuf> {
    match target_os {
        "macos" => Some(PathBuf::from(
            "/Library/Application Support/ClaudeCode/managed-settings.json",
        )),
        "linux" => Some(PathBuf::from("/etc/claude-code/managed-settings.json")),
        // Claude Code reads the system directory under Program Files and
        // ignores the legacy ProgramData path.
        "windows" => Some(PathBuf::from(
            r"C:\Program Files\ClaudeCode\managed-settings.json",
        )),
        _ => None,
    }
}

/// True when any Claude settings layer disables bypass permissions. Later
/// layers cannot re-enable a mode an earlier layer disabled.
pub fn claude_bypass_disabled(global_dir: &Path, project_root: Option<&Path>) -> bool {
    claude_bypass_disabled_with(
        global_dir,
        project_root,
        claude_managed_settings_path().as_deref(),
    )
}

fn claude_bypass_disabled_with(
    global_dir: &Path,
    project_root: Option<&Path>,
    managed_path: Option<&Path>,
) -> bool {
    let mut layers = claude_settings_layers(global_dir, project_root);
    if let Some(path) = managed_path {
        match read_json_layer(path, true) {
            JsonLayer::Value(value) => layers.push(value),
            JsonLayer::Missing => {}
            // An administrator policy that cannot be read safely must not
            // quietly allow a mode the file could have disabled.
            JsonLayer::Unsafe | JsonLayer::Invalid => return true,
        }
    }
    layers.iter().any(|layer| {
        layer
            .get("permissions")
            .and_then(|permissions| permissions.get("disableBypassPermissionsMode"))
            .and_then(Value::as_str)
            == Some("disable")
    })
}

fn claude_model_id(entry: &Value) -> Option<&str> {
    entry
        .as_str()
        .or_else(|| entry.get("id").and_then(Value::as_str))
        .or_else(|| entry.get("model").and_then(Value::as_str))
        .or_else(|| entry.get("value").and_then(Value::as_str))
        .or_else(|| entry.get("slug").and_then(Value::as_str))
        .map(str::trim)
        .filter(|model| !model.is_empty())
}

fn push_model(models: &mut Vec<String>, model: &str) {
    if !models.iter().any(|known| known == model) {
        models.push(model.to_string());
    }
}

fn model_ids_from_value(value: &Value) -> Vec<String> {
    let Some(entries) = value
        .as_array()
        .or_else(|| value.get("models").and_then(Value::as_array))
    else {
        return Vec::new();
    };
    let mut models = Vec::new();
    for entry in entries {
        if let Some(model) = claude_model_id(entry) {
            push_model(&mut models, model);
        }
    }
    models
}

fn model_ids_from_config(value: &Value) -> Vec<String> {
    if let Some(configs) = value.as_array() {
        for config in configs {
            let models = model_ids_from_value(config);
            if !models.is_empty() {
                return models;
            }
        }
        return Vec::new();
    }
    model_ids_from_value(value)
}

fn cached_catalog_models(value: &Value) -> Option<(i64, String, Vec<String>)> {
    let catalog = value.get("catalog")?;
    let surface = catalog.get("surface")?.as_str()?.to_string();
    let models = model_ids_from_config(catalog.get("config")?);
    if models.is_empty() {
        return None;
    }
    let fetched_at = value.get("fetchedAt").and_then(Value::as_i64).unwrap_or(0);
    Some((fetched_at, surface, models))
}

fn published_catalog_models(value: &Value) -> Option<(i64, Vec<String>)> {
    let decoded;
    let document = if value.get("document").is_some_and(Value::is_object) {
        value.get("document")?
    } else {
        let encoded = value.get("documentBytes")?.as_str()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        decoded = serde_json::from_slice::<Value>(&bytes).ok()?;
        &decoded
    };
    let config = document
        .get("surfaces")?
        .get("cc")?
        .get("model_selector_config")?;
    let models = model_ids_from_config(config);
    if models.is_empty() {
        return None;
    }
    let fetched_at = value.get("fetchedAt").and_then(Value::as_i64).unwrap_or(0);
    Some((fetched_at, models))
}

/// Model ids from Claude Code's own cached catalog for the `cc` (CLI) surface.
/// The cache is written by Claude Code itself, so baton does not need to guess
/// the model list or call a private endpoint. Falls back to the published
/// catalog document when no per-user `cc` entry exists; returns an empty list
/// when neither cache shape is present so the picker keeps its static fallback.
pub fn read_claude_model_catalog(claude_dir: &Path) -> Vec<String> {
    let cache_dir = claude_dir.join("cache").join("model-catalog");
    let Ok(entries) = std::fs::read_dir(&cache_dir) else {
        return Vec::new();
    };
    let mut newest_cached: Option<(i64, Vec<String>)> = None;
    let mut newest_published: Option<(i64, Vec<String>)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(value) = read_json_if_exists(&path) else {
            continue;
        };
        if let Some((fetched_at, surface, models)) = cached_catalog_models(&value) {
            if surface == "cc"
                && newest_cached
                    .as_ref()
                    .is_none_or(|(known, _)| fetched_at > *known)
            {
                newest_cached = Some((fetched_at, models));
            }
        } else if let Some((fetched_at, models)) = published_catalog_models(&value) {
            if newest_published
                .as_ref()
                .is_none_or(|(known, _)| fetched_at > *known)
            {
                newest_published = Some((fetched_at, models));
            }
        }
    }
    newest_cached
        .or(newest_published)
        .map(|(_, models)| models)
        .unwrap_or_default()
}

pub fn read_codex_harness_config(
    global_home: &Path,
    project_root: Option<&Path>,
) -> HarnessProviderConfig {
    let global = read_toml_if_exists(&global_home.join("config.toml"));
    let project =
        project_root.and_then(|root| read_toml_if_exists(&root.join(".codex").join("config.toml")));
    if global.is_none() && project.is_none() {
        return HarnessProviderConfig::default();
    }

    let mut merged = global
        .clone()
        .unwrap_or(toml::Value::Table(Default::default()));
    if let Some(toml::Value::Table(project_table)) = project {
        if let toml::Value::Table(merged_table) = &mut merged {
            for (key, value) in project_table {
                match (merged_table.get_mut(&key), &value) {
                    (Some(toml::Value::Table(existing)), toml::Value::Table(incoming)) => {
                        for (sub_key, sub_value) in incoming {
                            existing.insert(sub_key.clone(), sub_value.clone());
                        }
                    }
                    _ => {
                        merged_table.insert(key, value);
                    }
                }
            }
        }
    }

    let model = merged
        .get("model")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let model_provider = merged
        .get("model_provider")
        .and_then(toml::Value::as_str)
        .unwrap_or("openai")
        .to_string();
    let env_key_name = merged
        .get("model_providers")
        .and_then(|providers| providers.get(&model_provider))
        .and_then(|provider| provider.get("env_key"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let preferred_auth = merged
        .get("preferred_auth_method")
        .and_then(toml::Value::as_str);

    let auth_mode = match preferred_auth {
        Some("apikey") => Some(AuthMode::Api),
        Some("chatgpt") => Some(AuthMode::Subscription),
        _ => {
            if model_provider != "openai" && env_key_name.is_some() {
                Some(AuthMode::Api)
            } else {
                None
            }
        }
    };

    let permission_mode = merged
        .get("approval_policy")
        .and_then(toml::Value::as_str)
        .and_then(codex_approval_policy_map);

    HarnessProviderConfig {
        model,
        auth_mode,
        api_key: None,
        api_key_env_name: env_key_name,
        permission_mode,
        model_provider: Some(model_provider),
    }
}

/// Strips // and /* */ comments from JSONC text without touching string literals.
fn strip_jsonc_comments(contents: &str) -> String {
    let mut output = String::with_capacity(contents.len());
    let mut chars = contents.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            output.push(ch);
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    output.push(escaped);
                }
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                output.push(ch);
            }
            '/' => match chars.peek() {
                Some('/') => {
                    for skip in chars.by_ref() {
                        if skip == '\n' {
                            output.push('\n');
                            break;
                        }
                    }
                }
                Some('*') => {
                    chars.next();
                    let mut previous = '\0';
                    for skip in chars.by_ref() {
                        if previous == '*' && skip == '/' {
                            break;
                        }
                        if skip == '\n' {
                            output.push('\n');
                        }
                        previous = skip;
                    }
                }
                _ => output.push(ch),
            },
            _ => output.push(ch),
        }
    }
    output
}

/// Removes commas followed only by whitespace and a closing brace or bracket.
fn strip_jsonc_trailing_commas(contents: &str) -> String {
    let chars: Vec<char> = contents.chars().collect();
    let mut output = String::with_capacity(contents.len());
    let mut in_string = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if in_string {
            output.push(ch);
            if ch == '\\' && index + 1 < chars.len() {
                index += 1;
                output.push(chars[index]);
            } else if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            output.push(ch);
            index += 1;
            continue;
        }
        if ch == ',' {
            let mut lookahead = index + 1;
            while lookahead < chars.len() && chars[lookahead].is_whitespace() {
                lookahead += 1;
            }
            if lookahead < chars.len() && (chars[lookahead] == '}' || chars[lookahead] == ']') {
                index += 1;
                continue;
            }
        }
        output.push(ch);
        index += 1;
    }
    output
}

fn parse_jsonc(contents: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str(contents) {
        return Some(value);
    }
    let stripped = strip_jsonc_trailing_commas(&strip_jsonc_comments(contents));
    serde_json::from_str(&stripped).ok()
}

fn read_opencode_config_file(path: &Path) -> Option<Value> {
    if !path.is_file() {
        return None;
    }
    let contents = std::fs::read_to_string(path).ok()?;
    parse_jsonc(&contents)
}

/// Reads the opencode config (`opencode.json`/`opencode.jsonc`, global then
/// project) for the default `model` slug, e.g. `myprovider/zai-org/glm-5-3`.
/// Auth stays opencode's own concern: provider API keys live inside its config,
/// so baton neither injects keys nor overrides the billing mode.
pub fn read_opencode_harness_config(
    global_dir: &Path,
    project_root: Option<&Path>,
) -> HarnessProviderConfig {
    let global = read_opencode_config_file(&global_dir.join("opencode.json"))
        .or_else(|| read_opencode_config_file(&global_dir.join("opencode.jsonc")));
    let project = project_root.and_then(|root| {
        read_opencode_config_file(&root.join("opencode.json"))
            .or_else(|| read_opencode_config_file(&root.join("opencode.jsonc")))
    });
    let model = project
        .as_ref()
        .and_then(|layer| layer.get("model").and_then(Value::as_str))
        .or_else(|| {
            global
                .as_ref()
                .and_then(|layer| layer.get("model").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    HarnessProviderConfig {
        model,
        auth_mode: None,
        api_key: None,
        api_key_env_name: None,
        permission_mode: None,
        model_provider: None,
    }
}

/// Cursor CLI stores its approval preset in `cli-config.json`. The setting
/// values are the three names Cursor documents and writes itself; an unknown
/// value stays unset so a schema change cannot silently widen permissions.
pub fn read_cursor_harness_config(cursor_home: &Path) -> HarnessProviderConfig {
    let Some(value) = read_json_if_exists(&cursor_home.join("cli-config.json")) else {
        return HarnessProviderConfig::default();
    };
    let permission_mode = match value
        .get("approvalMode")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some("unrestricted") => Some(PermissionMode::BypassPermissions),
        Some("allowlist" | "auto-review") => Some(PermissionMode::Default),
        _ => None,
    };
    HarnessProviderConfig {
        permission_mode,
        ..HarnessProviderConfig::default()
    }
}

/// Grok stores the model used by new sessions under `[models] default`.
pub fn read_grok_harness_config(grok_home: &Path) -> HarnessProviderConfig {
    let Some(value) = read_toml_if_exists(&grok_home.join("config.toml")) else {
        return HarnessProviderConfig::default();
    };
    let model = value
        .get("models")
        .and_then(toml::Value::as_table)
        .and_then(|models| models.get("default"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    HarnessProviderConfig {
        model,
        ..HarnessProviderConfig::default()
    }
}

fn antigravity_permission_mode(value: &Value) -> Option<PermissionMode> {
    if value.get("toolPermission").and_then(Value::as_str) == Some("always-proceed") {
        return Some(PermissionMode::BypassPermissions);
    }
    match value.get("agentMode").and_then(Value::as_str) {
        Some("" | "default") => Some(PermissionMode::Default),
        Some("accept-edits") => Some(PermissionMode::AcceptEdits),
        Some("auto") => Some(PermissionMode::AcceptEdits),
        Some("plan") => Some(PermissionMode::Plan),
        _ => match value.get("toolPermission").and_then(Value::as_str) {
            Some("request-review" | "proceed-in-sandbox" | "strict") => {
                Some(PermissionMode::Default)
            }
            _ => None,
        },
    }
}

fn gemini_model(value: &Value) -> Option<String> {
    value
        .get("model")
        .and_then(|model| {
            model
                .as_str()
                .or_else(|| model.get("name").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
}

fn gemini_permission_mode(value: &Value) -> Option<PermissionMode> {
    match value
        .get("general")
        .and_then(|general| general.get("defaultApprovalMode"))
        .and_then(Value::as_str)
    {
        Some("default") => Some(PermissionMode::Default),
        Some("auto_edit") => Some(PermissionMode::AcceptEdits),
        Some("plan") => Some(PermissionMode::Plan),
        Some("yolo") => Some(PermissionMode::BypassPermissions),
        _ => None,
    }
}

fn read_gemini_harness_config(gemini_home: &Path) -> HarnessProviderConfig {
    let Some(value) = read_json_if_exists(&gemini_home.join("settings.json")) else {
        return HarnessProviderConfig::default();
    };
    HarnessProviderConfig {
        model: gemini_model(&value),
        permission_mode: gemini_permission_mode(&value),
        ..HarnessProviderConfig::default()
    }
}

/// Antigravity CLI keeps a sparse `settings.json`; a legacy Gemini CLI
/// `settings.json` is the fallback when the CLI has not written one. The
/// model, execution mode, and tool preset are the values both formats expose
/// without loading credentials or account state.
pub fn read_antigravity_harness_config(gemini_home: &Path) -> HarnessProviderConfig {
    if let Some(value) = read_json_if_exists(&gemini_home.join("antigravity-cli/settings.json")) {
        let auth_mode = match value.get("modelProvider").and_then(Value::as_str) {
            Some("gemini") => Some(AuthMode::Api),
            _ => None,
        };
        return HarnessProviderConfig {
            model: value
                .get("model")
                .and_then(Value::as_str)
                .and_then(crate::models::antigravity_model_id),
            auth_mode,
            permission_mode: antigravity_permission_mode(&value),
            ..HarnessProviderConfig::default()
        };
    }
    read_gemini_harness_config(gemini_home)
}

/// Optional per-harness roots. `None` reads the platform default for that
/// harness, so callers that need an isolated test tree can pass every root and
/// production keeps the same discovery paths.
#[derive(Debug, Clone, Copy, Default)]
pub struct HarnessConfigHomes<'a> {
    pub claude: Option<&'a Path>,
    pub codex: Option<&'a Path>,
    pub opencode: Option<&'a Path>,
    pub cursor: Option<&'a Path>,
    pub grok: Option<&'a Path>,
    pub gemini: Option<&'a Path>,
}

pub fn read_harness_config(
    provider: ProviderId,
    project_root: Option<&Path>,
    homes: HarnessConfigHomes<'_>,
) -> HarnessProviderConfig {
    match provider {
        ProviderId::Claude => read_claude_harness_config(
            homes
                .claude
                .unwrap_or(&crate::paths::claude_global_settings_dir()),
            project_root,
        ),
        ProviderId::Codex => read_codex_harness_config(
            homes.codex.unwrap_or(&crate::paths::codex_global_home()),
            project_root,
        ),
        ProviderId::OpenCode => read_opencode_harness_config(
            homes
                .opencode
                .unwrap_or(&crate::paths::opencode_global_config_dir()),
            project_root,
        ),
        ProviderId::Cursor => {
            read_cursor_harness_config(homes.cursor.unwrap_or(&crate::paths::cursor_global_home()))
        }
        ProviderId::Grok => {
            read_grok_harness_config(homes.grok.unwrap_or(&crate::paths::grok_global_home()))
        }
        ProviderId::Antigravity => read_antigravity_harness_config(
            homes.gemini.unwrap_or(&crate::paths::gemini_global_home()),
        ),
    }
}

/// Reports malformed or unsafe harness settings files without changing the
/// readers. A missing file is normal; an unreadable, symlinked, oversized, or
/// unparsable file gets one diagnostic so the import report can name it.
pub fn harness_config_diagnostics(
    project_root: Option<&Path>,
    homes: HarnessConfigHomes<'_>,
) -> Vec<ConfigDiagnostic> {
    let mut diagnostics = Vec::new();
    let push_json =
        |out: &mut Vec<ConfigDiagnostic>, source: &str, path: &Path| match read_json_layer(
            path, false,
        ) {
            JsonLayer::Unsafe => out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "unsafe or unreadable JSON settings".to_string(),
            }),
            JsonLayer::Invalid => out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "invalid JSON".to_string(),
            }),
            JsonLayer::Missing | JsonLayer::Value(_) => {}
        };
    let push_toml =
        |out: &mut Vec<ConfigDiagnostic>, source: &str, path: &Path| match read_toml_layer(path) {
            Err(TomlLayer::Unsafe) => out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "unsafe or unreadable TOML config".to_string(),
            }),
            Err(TomlLayer::Invalid) => out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "invalid TOML".to_string(),
            }),
            Err(TomlLayer::Missing) | Ok(_) => {}
        };
    let push_opencode = |out: &mut Vec<ConfigDiagnostic>, source: &str, path: &Path| {
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            return;
        };
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.len() > SETTINGS_MAX_BYTES
        {
            out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "unsafe or unreadable JSONC config".to_string(),
            });
            return;
        }
        let Ok(contents) = crate::text_input::read(path) else {
            out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "unreadable JSONC config".to_string(),
            });
            return;
        };
        if parse_jsonc(&contents).is_none() {
            out.push(ConfigDiagnostic {
                source: source.to_string(),
                path: path.to_string_lossy().to_string(),
                error: "invalid JSONC".to_string(),
            });
        }
    };

    let default_claude = crate::paths::claude_global_settings_dir();
    let claude = homes.claude.unwrap_or(&default_claude);
    push_json(&mut diagnostics, "claude", &claude.join("settings.json"));
    if let Some(root) = project_root {
        push_json(
            &mut diagnostics,
            "claude",
            &root.join(".claude/settings.json"),
        );
        push_json(
            &mut diagnostics,
            "claude",
            &root.join(".claude/settings.local.json"),
        );
    }

    let default_codex = crate::paths::codex_global_home();
    let codex = homes.codex.unwrap_or(&default_codex);
    push_toml(&mut diagnostics, "codex", &codex.join("config.toml"));
    if let Some(root) = project_root {
        push_toml(&mut diagnostics, "codex", &root.join(".codex/config.toml"));
    }

    let default_opencode = crate::paths::opencode_global_config_dir();
    let opencode = homes.opencode.unwrap_or(&default_opencode);
    push_opencode(
        &mut diagnostics,
        "opencode",
        &opencode.join("opencode.json"),
    );
    push_opencode(
        &mut diagnostics,
        "opencode",
        &opencode.join("opencode.jsonc"),
    );
    if let Some(root) = project_root {
        push_opencode(&mut diagnostics, "opencode", &root.join("opencode.json"));
        push_opencode(&mut diagnostics, "opencode", &root.join("opencode.jsonc"));
    }

    let default_cursor = crate::paths::cursor_global_home();
    let cursor = homes.cursor.unwrap_or(&default_cursor);
    push_json(&mut diagnostics, "cursor", &cursor.join("cli-config.json"));
    let default_grok = crate::paths::grok_global_home();
    let grok = homes.grok.unwrap_or(&default_grok);
    push_toml(&mut diagnostics, "grok", &grok.join("config.toml"));
    let default_gemini = crate::paths::gemini_global_home();
    let gemini = homes.gemini.unwrap_or(&default_gemini);
    push_json(&mut diagnostics, "gemini", &gemini.join("settings.json"));
    push_json(
        &mut diagnostics,
        "antigravity",
        &gemini.join("antigravity-cli/settings.json"),
    );
    diagnostics.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.path.cmp(&right.path))
    });
    diagnostics
}

pub fn default_config_dirs() -> (PathBuf, PathBuf) {
    (
        crate::paths::claude_global_settings_dir(),
        crate::paths::codex_global_home(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opencode_config_supplies_its_default_model() {
        let root = tempfile::tempdir().unwrap();
        let global = root.path().join("global");
        write_settings(&global, "opencode.json", r#"{"model":"myprovider/fast"}"#);
        let config = read_opencode_harness_config(&global, None);
        assert_eq!(config.model.as_deref(), Some("myprovider/fast"));
    }

    #[test]
    fn a_project_opencode_config_overrides_the_global_model() {
        let root = tempfile::tempdir().unwrap();
        let global = root.path().join("global");
        let project = root.path().join("project");
        write_settings(&global, "opencode.json", r#"{"model":"global/slow"}"#);
        write_settings(&project, "opencode.json", r#"{"model":"project/fast"}"#);
        let config = read_opencode_harness_config(&global, Some(&project));
        assert_eq!(config.model.as_deref(), Some("project/fast"));
    }

    #[test]
    fn an_opencode_jsonc_config_with_comments_is_read() {
        let root = tempfile::tempdir().unwrap();
        let global = root.path().join("global");
        write_settings(
            &global,
            "opencode.jsonc",
            "{\n  // the harness default\n  \"model\": \"myprovider/jsonc\"\n}\n",
        );
        let config = read_opencode_harness_config(&global, None);
        assert_eq!(config.model.as_deref(), Some("myprovider/jsonc"));
    }

    #[test]
    fn an_opencode_config_without_a_model_leaves_it_unset() {
        let root = tempfile::tempdir().unwrap();
        let global = root.path().join("global");
        write_settings(&global, "opencode.json", r#"{"mcp":{}}"#);
        let config = read_opencode_harness_config(&global, None);
        assert_eq!(config.model, None);
    }

    #[test]
    fn cursor_settings_read_each_documented_approval_mode() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cli-config.json");
        for (value, expected) in [
            ("unrestricted", PermissionMode::BypassPermissions),
            ("allowlist", PermissionMode::Default),
            ("auto-review", PermissionMode::Default),
        ] {
            std::fs::write(&path, format!(r#"{{"approvalMode":"{value}"}}"#)).unwrap();
            let config = read_cursor_harness_config(root.path());
            assert_eq!(config.permission_mode, Some(expected), "{value}");
        }
        std::fs::write(&path, r#"{"approvalMode":"future-mode"}"#).unwrap();
        assert_eq!(
            read_cursor_harness_config(root.path()).permission_mode,
            None
        );
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(
            read_cursor_harness_config(root.path()).permission_mode,
            None
        );
    }

    #[test]
    fn grok_settings_read_the_default_model_and_refuse_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join("grok");
        write_settings(
            &config_dir,
            "config.toml",
            r#"[models]
default = "grok-4.6"
"#,
        );
        assert_eq!(
            read_grok_harness_config(&config_dir).model.as_deref(),
            Some("grok-4.6")
        );

        let target = root.path().join("outside.toml");
        std::fs::write(&target, "[models]\ndefault = \"outside\"\n").unwrap();
        std::fs::remove_file(config_dir.join("config.toml")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, config_dir.join("config.toml")).unwrap();
        #[cfg(not(unix))]
        std::fs::copy(&target, config_dir.join("config.toml")).unwrap();
        #[cfg(unix)]
        assert_eq!(read_grok_harness_config(&config_dir).model, None);
    }

    #[test]
    fn antigravity_settings_read_the_model_mode_and_tool_preset() {
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join("gemini");
        write_settings(
            &config_dir,
            "antigravity-cli/settings.json",
            r#"{"model":"gemini-4","agentMode":"accept-edits","toolPermission":"request-review"}"#,
        );
        let config = read_antigravity_harness_config(&config_dir);
        assert_eq!(config.model.as_deref(), Some("gemini-4"));
        assert_eq!(config.permission_mode, Some(PermissionMode::AcceptEdits));

        write_settings(
            &config_dir,
            "antigravity-cli/settings.json",
            r#"{"model":"Gemini 4 Carbon (High)"}"#,
        );
        let config = read_antigravity_harness_config(&config_dir);
        assert_eq!(config.model.as_deref(), Some("gemini-4-carbon-high"));

        write_settings(
            &config_dir,
            "antigravity-cli/settings.json",
            r#"{"agentMode":"plan","toolPermission":"always-proceed","modelProvider":"gemini"}"#,
        );
        let config = read_antigravity_harness_config(&config_dir);
        assert_eq!(
            config.permission_mode,
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(config.auth_mode, Some(AuthMode::Api));

        write_settings(
            &config_dir,
            "antigravity-cli/settings.json",
            r#"{"agentMode":"auto"}"#,
        );
        let config = read_antigravity_harness_config(&config_dir);
        assert_eq!(config.permission_mode, Some(PermissionMode::AcceptEdits));

        std::fs::remove_file(config_dir.join("antigravity-cli/settings.json")).unwrap();
        write_settings(
            &config_dir,
            "settings.json",
            r#"{"model":{"name":"gemini-legacy"},"general":{"defaultApprovalMode":"auto_edit"}}"#,
        );
        let config = read_antigravity_harness_config(&config_dir);
        assert_eq!(config.model.as_deref(), Some("gemini-legacy"));
        assert_eq!(config.permission_mode, Some(PermissionMode::AcceptEdits));
    }

    #[test]
    fn read_harness_config_uses_every_configured_home() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude-empty");
        let codex = root.path().join("codex-empty");
        let opencode = root.path().join("opencode-empty");
        for dir in [&claude, &codex, &opencode] {
            std::fs::create_dir_all(dir).unwrap();
        }
        write_settings(
            root.path(),
            "cursor/cli-config.json",
            r#"{"approvalMode":"unrestricted"}"#,
        );
        write_settings(
            root.path(),
            "grok/config.toml",
            "[models]\ndefault = \"grok-runtime\"\n",
        );
        write_settings(
            root.path(),
            "gemini/antigravity-cli/settings.json",
            r#"{"model":"gemini-runtime","agentMode":"plan"}"#,
        );
        let homes = HarnessConfigHomes {
            claude: Some(&claude),
            codex: Some(&codex),
            opencode: Some(&opencode),
            cursor: Some(&root.path().join("cursor")),
            grok: Some(&root.path().join("grok")),
            gemini: Some(&root.path().join("gemini")),
        };

        let cursor = read_harness_config(ProviderId::Cursor, None, homes);
        assert_eq!(
            cursor.permission_mode,
            Some(PermissionMode::BypassPermissions)
        );
        let grok = read_harness_config(ProviderId::Grok, None, homes);
        assert_eq!(grok.model.as_deref(), Some("grok-runtime"));
        let antigravity = read_harness_config(ProviderId::Antigravity, None, homes);
        assert_eq!(antigravity.model.as_deref(), Some("gemini-runtime"));
        assert_eq!(antigravity.permission_mode, Some(PermissionMode::Plan));
    }

    #[test]
    fn a_utf16_settings_file_is_read() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let body = r#"{"model":"opus"}"#;
        let mut bytes = vec![0xff, 0xfe];
        for unit in body.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();

        let value = read_json_if_exists(&path).unwrap();

        assert_eq!(value["model"], "opus");
    }

    fn write_settings(root: &Path, relative: &str, body: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn a_global_disable_turns_off_bypass() {
        let global = tempfile::tempdir().unwrap();
        write_settings(
            global.path(),
            "settings.json",
            r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
        );

        assert!(claude_bypass_disabled(global.path(), None));
    }

    #[test]
    fn a_project_disable_turns_off_bypass_with_a_clean_global() {
        let global = tempfile::tempdir().unwrap();
        write_settings(global.path(), "settings.json", r#"{"model":"opus"}"#);
        let project = tempfile::tempdir().unwrap();
        write_settings(
            project.path(),
            ".claude/settings.json",
            r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
        );

        assert!(claude_bypass_disabled(global.path(), Some(project.path())));
    }

    #[test]
    fn a_local_disable_turns_off_bypass() {
        let global = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        write_settings(
            project.path(),
            ".claude/settings.local.json",
            r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
        );

        assert!(claude_bypass_disabled(global.path(), Some(project.path())));
    }

    #[test]
    fn no_settings_layer_keeps_bypass_enabled() {
        let global = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();

        assert!(!claude_bypass_disabled(global.path(), Some(project.path())));
    }

    #[test]
    fn allow_does_not_turn_off_bypass() {
        let global = tempfile::tempdir().unwrap();
        write_settings(
            global.path(),
            "settings.json",
            r#"{"permissions":{"disableBypassPermissionsMode":"allow"}}"#,
        );

        assert!(!claude_bypass_disabled(global.path(), None));
    }

    #[test]
    fn a_later_allow_does_not_override_an_earlier_disable() {
        let global = tempfile::tempdir().unwrap();
        write_settings(
            global.path(),
            "settings.json",
            r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
        );
        let project = tempfile::tempdir().unwrap();
        write_settings(
            project.path(),
            ".claude/settings.json",
            r#"{"permissions":{"disableBypassPermissionsMode":"allow"}}"#,
        );

        assert!(claude_bypass_disabled(global.path(), Some(project.path())));
    }

    #[test]
    fn a_managed_policy_disable_turns_off_bypass() {
        let global = tempfile::tempdir().unwrap();
        let managed = tempfile::tempdir().unwrap();
        let path = managed.path().join("managed-settings.json");
        std::fs::write(
            &path,
            r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
        )
        .unwrap();

        assert!(claude_bypass_disabled_with(
            global.path(),
            None,
            Some(&path)
        ));
        assert!(!claude_bypass_disabled_with(
            global.path(),
            None,
            Some(&managed.path().join("missing.json"))
        ));
    }

    #[test]
    fn a_malformed_managed_settings_file_disables_bypass() {
        let global = tempfile::tempdir().unwrap();
        let managed = tempfile::tempdir().unwrap();
        let path = managed.path().join("managed-settings.json");
        std::fs::write(&path, "{not json").unwrap();

        assert!(claude_bypass_disabled_with(
            global.path(),
            None,
            Some(&path)
        ));
    }

    #[test]
    fn an_oversized_managed_settings_file_disables_bypass() {
        let global = tempfile::tempdir().unwrap();
        let managed = tempfile::tempdir().unwrap();
        let path = managed.path().join("managed-settings.json");
        std::fs::write(&path, vec![b' '; SETTINGS_MAX_BYTES as usize + 1]).unwrap();

        assert!(claude_bypass_disabled_with(
            global.path(),
            None,
            Some(&path)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_managed_settings_file_disables_bypass() {
        use std::os::unix::fs::symlink;

        let global = tempfile::tempdir().unwrap();
        let managed = tempfile::tempdir().unwrap();
        let real = managed.path().join("real.json");
        std::fs::write(
            &real,
            r#"{"permissions":{"disableBypassPermissionsMode":"allow"}}"#,
        )
        .unwrap();
        let path = managed.path().join("managed-settings.json");
        symlink(&real, &path).unwrap();

        assert!(claude_bypass_disabled_with(
            global.path(),
            None,
            Some(&path)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn settings_owner_allowed_accepts_the_user_and_root_for_managed_files() {
        assert!(settings_owner_allowed(502, 502, false));
        assert!(!settings_owner_allowed(0, 502, false));
        assert!(settings_owner_allowed(0, 502, true));
        assert!(!settings_owner_allowed(501, 502, true));
    }

    #[test]
    fn windows_settings_owner_allowed_accepts_the_user_administrators_and_managed_system_sids() {
        let user = "S-1-5-21-1000-2000-3000-1001";
        let administrators = "S-1-5-32-544";
        let system = "S-1-5-18";
        let trusted_installer = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        assert!(windows_settings_owner_allowed(user, user, false));
        assert!(windows_settings_owner_allowed(administrators, user, false));
        assert!(!windows_settings_owner_allowed(system, user, false));
        assert!(!windows_settings_owner_allowed(
            trusted_installer,
            user,
            false
        ));
        assert!(windows_settings_owner_allowed(system, user, true));
        assert!(windows_settings_owner_allowed(
            trusted_installer,
            user,
            true
        ));
        assert!(!windows_settings_owner_allowed(
            "S-1-5-21-9-9-9-9",
            user,
            true
        ));
    }

    #[test]
    fn managed_settings_path_uses_each_platforms_claude_system_directory() {
        assert_eq!(
            claude_managed_settings_path_for("macos"),
            Some(PathBuf::from(
                "/Library/Application Support/ClaudeCode/managed-settings.json"
            ))
        );
        assert_eq!(
            claude_managed_settings_path_for("linux"),
            Some(PathBuf::from("/etc/claude-code/managed-settings.json"))
        );
        assert_eq!(
            claude_managed_settings_path_for("windows"),
            Some(PathBuf::from(
                r"C:\Program Files\ClaudeCode\managed-settings.json"
            ))
        );
        assert_eq!(claude_managed_settings_path_for("freebsd"), None);
        assert_eq!(
            claude_managed_settings_path(),
            claude_managed_settings_path_for(std::env::consts::OS)
        );
    }

    #[test]
    fn a_malformed_settings_file_is_ignored() {
        let global = tempfile::tempdir().unwrap();
        write_settings(global.path(), "settings.json", "{not json");

        assert!(!claude_bypass_disabled(global.path(), None));
    }

    #[test]
    fn diagnostics_name_malformed_json_and_toml_settings() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join("claude");
        let codex = root.path().join("codex");
        let opencode = root.path().join("opencode");
        let cursor = root.path().join("cursor");
        let grok = root.path().join("grok");
        let gemini = root.path().join("gemini");
        let project = root.path().join("project");
        write_settings(&claude, "settings.json", "{not json");
        write_settings(
            &project.join(".claude"),
            "settings.local.json",
            "{still not json",
        );
        write_settings(&codex, "config.toml", "model = [");
        write_settings(&gemini, "settings.json", "{not json");
        write_settings(&opencode, "opencode.json", r#"{"model":"ok"}"#);
        write_settings(
            &cursor,
            "cli-config.json",
            r#"{"approvalMode":"allowlist"}"#,
        );
        write_settings(&grok, "config.toml", "models = { default = \"grok\" }\n");
        let homes = HarnessConfigHomes {
            claude: Some(&claude),
            codex: Some(&codex),
            opencode: Some(&opencode),
            cursor: Some(&cursor),
            grok: Some(&grok),
            gemini: Some(&gemini),
        };

        let diagnostics = harness_config_diagnostics(Some(&project), homes);

        let errors: Vec<_> = diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.source.as_str(), diagnostic.error.as_str()))
            .collect();
        assert_eq!(
            errors
                .iter()
                .filter(|(_, error)| *error == "invalid JSON")
                .count(),
            3
        );
        assert_eq!(
            errors
                .iter()
                .filter(|(_, error)| *error == "invalid TOML")
                .count(),
            1
        );
        assert!(errors.iter().any(|(source, _)| *source == "claude"));
        assert!(errors.iter().any(|(source, _)| *source == "codex"));
        assert!(errors.iter().any(|(source, _)| *source == "gemini"));
        assert!(!errors.iter().any(|(source, _)| *source == "opencode"));
        assert!(!errors.iter().any(|(source, _)| *source == "cursor"));
        assert!(!errors.iter().any(|(source, _)| *source == "grok"));
    }
    #[cfg(unix)]
    #[test]
    fn a_lenient_settings_reader_refuses_a_symlink() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("real.json");
        std::fs::write(&target, r#"{"skillOverrides":{"demo":"off"}}"#).unwrap();
        let link = root.path().join("settings.json");
        symlink(&target, &link).unwrap();

        assert!(read_lenient_json(&link, false).is_none());
        assert_eq!(
            read_lenient_json(&target, false)
                .and_then(|value| value.get("skillOverrides").cloned()),
            Some(serde_json::json!({"demo": "off"}))
        );
    }
}
