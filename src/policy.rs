//! A machine-wide managed policy. An administrator places one JSON file in the
//! platform policy path, or points BATON_POLICY_FILE at it for a portable
//! install. Baton loads it at startup, refuses an invalid or ambiguous file,
//! and enforces the permission-mode cap on every mode change.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::types::{PermissionMode, ProviderId, ProviderKey};

pub use crate::policy_remote::RemotePolicy;

pub const POLICY_ENV: &str = "BATON_POLICY_FILE";
pub const MAX_POLICY_BYTES: u64 = 64 * 1024;
const MAX_ORGANIZATION_CHARS: usize = 120;
const MAX_SUPPORT_URL_CHARS: usize = 2048;

pub const SETTING_DEFAULT_MODE: &str = "defaultMode";
pub const SETTING_NOTIFICATIONS_BELL: &str = "notificationsBell";
pub const SETTING_SCHEDULE_MISSED_RUN: &str = "scheduleMissedRun";
pub const SETTING_AUTO_MEMORY: &str = "autoMemory";
pub const SETTING_DELETE_OLD_TOOL_CALLS: &str = "deleteOldToolCalls";
const MANAGED_SETTINGS: [&str; 5] = [
    SETTING_DEFAULT_MODE,
    SETTING_NOTIFICATIONS_BELL,
    SETTING_SCHEDULE_MISSED_RUN,
    SETTING_AUTO_MEMORY,
    SETTING_DELETE_OLD_TOOL_CALLS,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub schema_version: u32,
    pub organization: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, ManagedSetting>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    /// Replaces this document with the policy at the named signed remote URL,
    /// so a pointer has no settings or limits of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemotePolicy>,
}

/// One setting managed by the policy. `locked: true` enforces the value and
/// refuses user writes. `locked: false` supplies a default that a user write
/// can override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedSetting {
    pub value: SettingValue,
    #[serde(default)]
    pub locked: bool,
}

/// A policy setting is a string or a boolean. Numbers and objects are refused
/// because no Baton setting uses them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    String(String),
    Bool(bool),
}

impl SettingValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            Self::Bool(_) => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::String(_) => None,
        }
    }

    fn json(&self) -> serde_json::Value {
        match self {
            Self::String(value) => serde_json::Value::String(value.clone()),
            Self::Bool(value) => serde_json::Value::Bool(*value),
        }
    }

    pub fn display(&self) -> String {
        match self {
            Self::String(value) => value.clone(),
            Self::Bool(value) => value.to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_permission_mode: Option<String>,
    /// Built-in providers allowed to start a turn. Absence means every
    /// provider is allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_providers: Option<Vec<String>>,
    /// Whether configured ACP agents remain allowed under an allowlist.
    /// Absence means they are denied when `allowedProviders` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_configured_agents: Option<bool>,
    /// Whether the remote surfaces are available. Absence means enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_remote: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<Updates>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keymap: Option<KeymapPolicy>,
}

/// Update policy. This version supports `auto` and `off`; a custom feed URL
/// remains a separate release feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Updates {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feed_url: Option<String>,
}

/// Keymap policy. `bindings` replaces the built-in defaults, and `locked`
/// refuses every rebind and ignores the user's `keymap` config. An empty
/// object is refused so an administrator typo cannot silently do nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeymapPolicy {
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPolicy {
    pub source: String,
    pub fingerprint: String,
    pub policy: Policy,
    pub allowed_providers: Option<Vec<ProviderId>>,
    pub allow_configured_agents: bool,
}

impl LoadedPolicy {
    pub fn organization(&self) -> &str {
        self.policy.organization.trim()
    }

    pub fn max_permission_mode(&self) -> Option<PermissionMode> {
        self.policy
            .limits
            .as_ref()
            .and_then(|limits| limits.max_permission_mode.as_deref())
            .and_then(PermissionMode::parse)
    }

    /// True when `mode` is at or below the policy cap. A policy without a cap
    /// allows every mode.
    pub fn within_cap(&self, mode: PermissionMode) -> bool {
        match self.max_permission_mode() {
            Some(cap) => mode.within_ceiling(cap),
            None => true,
        }
    }

    /// The mode a change would use under this policy: the requested mode when
    /// it is within the cap, or the cap itself.
    pub fn cap(&self, mode: PermissionMode) -> PermissionMode {
        match self.max_permission_mode() {
            Some(cap) if !mode.within_ceiling(cap) => cap,
            _ => mode,
        }
    }

    /// A denial for a provider that the allowlist excludes. A policy without
    /// an allowlist denies nothing.
    pub fn provider_denial(&self, key: &ProviderKey) -> Option<String> {
        let allowed = self.allowed_providers.as_ref()?;
        let names = self.allowed_provider_names().unwrap_or_default();
        match key.builtin() {
            Some(provider) if allowed.contains(&provider) => None,
            Some(_) => Some(format!(
                "{} policy allows {names}; {key} is not available",
                self.organization()
            )),
            None if self.allow_configured_agents => None,
            None => Some(format!(
                "{} policy allows {names} and no configured agents; {key} is not available",
                self.organization()
            )),
        }
    }

    pub fn allowed_provider_names(&self) -> Option<String> {
        self.allowed_providers.as_ref().map(|providers| {
            providers
                .iter()
                .map(|provider| provider.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
    }

    pub fn configured_agents_allowed(&self) -> bool {
        self.allowed_providers.is_none() || self.allow_configured_agents
    }

    pub fn allow_remote(&self) -> bool {
        self.policy
            .limits
            .as_ref()
            .and_then(|limits| limits.allow_remote)
            .unwrap_or(true)
    }

    pub fn remote_denial(&self) -> Option<String> {
        (!self.allow_remote()).then(|| {
            format!(
                "{} policy disables remote access; serve, attach, grants, MCP HTTP, host start, and SSH commands are not available",
                self.organization()
            )
        })
    }

    pub fn update_mode(&self) -> &str {
        self.policy
            .limits
            .as_ref()
            .and_then(|limits| limits.updates.as_ref())
            .and_then(|updates| updates.mode.as_deref())
            .unwrap_or("auto")
    }

    pub fn update_denial(&self) -> Option<String> {
        (self.update_mode() == "off").then(|| {
            format!(
                "{} policy disables updates; baton update is not available",
                self.organization()
            )
        })
    }

    pub fn update_feed_url(&self) -> Option<&str> {
        self.policy
            .limits
            .as_ref()
            .and_then(|limits| limits.updates.as_ref())
            .and_then(|updates| updates.feed_url.as_deref())
            .filter(|url| !url.trim().is_empty())
    }

    pub fn keymap_policy(&self) -> Option<&KeymapPolicy> {
        self.policy
            .limits
            .as_ref()
            .and_then(|limits| limits.keymap.as_ref())
    }

    pub fn keymap_locked(&self) -> bool {
        self.keymap_policy().is_some_and(|keymap| keymap.locked)
    }

    /// The policy-supplied base bindings, when the policy sets any.
    pub fn keymap_bindings(&self) -> Option<&BTreeMap<String, String>> {
        self.keymap_policy()
            .map(|keymap| &keymap.bindings)
            .filter(|bindings| !bindings.is_empty())
    }

    /// A refusal for a keymap change this policy locks.
    pub fn keymap_denial(&self) -> Option<String> {
        self.keymap_locked().then(|| {
            format!(
                "{} policy locks the keymap; rebinding is not available",
                self.organization()
            )
        })
    }

    /// Any managed value, locked or a default.
    pub fn setting(&self, key: &str) -> Option<&ManagedSetting> {
        self.policy
            .settings
            .as_ref()
            .and_then(|settings| settings.get(key))
    }

    pub fn setting_string(&self, key: &str) -> Option<&str> {
        self.setting(key)?.value.as_str()
    }

    pub fn setting_bool(&self, key: &str) -> Option<bool> {
        self.setting(key)?.value.as_bool()
    }

    pub fn setting_is_locked(&self, key: &str) -> bool {
        self.setting(key).is_some_and(|setting| setting.locked)
    }

    /// The locked value for a known setting, if this policy enforces one.
    pub fn locked_setting(&self, key: &str) -> Option<&ManagedSetting> {
        self.setting(key).filter(|setting| setting.locked)
    }

    pub fn locked_string(&self, key: &str) -> Option<&str> {
        self.locked_setting(key)?.value.as_str()
    }

    pub fn locked_bool(&self, key: &str) -> Option<bool> {
        self.locked_setting(key)?.value.as_bool()
    }

    /// A short label for a locked setting, for example
    /// `Example Corp policy locks default session mode at single`.
    pub fn locked_setting_label(&self, key: &str, label: &str) -> Option<String> {
        let setting = self.locked_setting(key)?;
        Some(format!(
            "{} policy locks {label} at {}",
            self.organization(),
            setting.value.display()
        ))
    }

    pub fn summary_json(&self) -> serde_json::Value {
        serde_json::json!({
            "source": self.source,
            "fingerprint": self.fingerprint,
            "organization": self.organization(),
            "supportUrl": self.policy.support_url,
            "schemaVersion": self.policy.schema_version,
            "maxPermissionMode": self.max_permission_mode().map(|mode| mode.as_str()),
            "allowedProviders": self.allowed_providers.as_ref().map(|providers| {
                providers
                    .iter()
                    .map(|provider| provider.as_str())
                    .collect::<Vec<_>>()
            }),
            "allowConfiguredAgents": self.configured_agents_allowed(),
            "allowRemote": self.allow_remote(),
            "updates": {
                "mode": self.update_mode(),
                "feedUrl": self.update_feed_url(),
            },
            "keymap": self.keymap_policy().map(|keymap| {
                serde_json::json!({
                    "locked": keymap.locked,
                    "bindings": keymap.bindings,
                })
            }),
            "settings": self
                .policy
                .settings
                .iter()
                .flatten()
                .map(|(key, setting)| {
                    (
                        key.clone(),
                        serde_json::json!({
                            "value": setting.value.json(),
                            "locked": setting.locked,
                        }),
                    )
                })
                .collect::<serde_json::Map<String, serde_json::Value>>(),
        })
    }
}

/// The policy file for this platform. `BATON_POLICY_FILE` replaces it for a
/// portable install or a test. The environment path must exist; a typo must
/// not silently disable the policy.
pub fn platform_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Library/Application Support/Baton/policy.json")
    }
    #[cfg(target_os = "linux")]
    {
        PathBuf::from("/etc/baton/policy.json")
    }
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(r"C:\ProgramData\Baton\policy.json")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        PathBuf::from("/etc/baton/policy.json")
    }
}

fn env_path() -> Result<Option<PathBuf>> {
    let Some(value) = std::env::var_os(POLICY_ENV) else {
        return Ok(None);
    };
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        bail!("{POLICY_ENV} is empty");
    }
    Ok(Some(path))
}

/// Loads the machine policy, or `None` when no policy is installed. An
/// installed but unreadable, invalid, or symlinked file is an error so Baton
/// fails closed instead of running without the administrator's cap.
pub fn load() -> Result<Option<LoadedPolicy>> {
    let override_path = env_path()?;
    load_with(&platform_path(), override_path.as_deref())
}

/// Loads the machine policy off the async executor. A remote pointer can
/// download its document, so async callers use this instead of `load`.
pub async fn load_async() -> Result<Option<LoadedPolicy>> {
    load_with_async(
        platform_path(),
        env_path()?,
        Some(crate::policy_remote::cache_path()),
    )
    .await
}

pub(crate) async fn load_with_async(
    platform: PathBuf,
    override_path: Option<PathBuf>,
    cache: Option<PathBuf>,
) -> Result<Option<LoadedPolicy>> {
    tokio::task::spawn_blocking(move || {
        load_with_cache(&platform, override_path.as_deref(), cache.as_deref())
    })
    .await
    .map_err(|error| anyhow::anyhow!("the policy loader did not finish: {error}"))?
}

/// Loads one policy source. The platform file is authoritative when it exists;
/// an override is used only when no platform file is installed. Two sources are
/// refused so a user cannot shadow an administrator file with a weaker one.
fn load_with(platform: &Path, override_path: Option<&Path>) -> Result<Option<LoadedPolicy>> {
    let cache = crate::policy_remote::cache_path();
    load_with_cache(platform, override_path, Some(cache.as_path()))
}

fn load_with_cache(
    platform: &Path,
    override_path: Option<&Path>,
    cache: Option<&Path>,
) -> Result<Option<LoadedPolicy>> {
    let platform_exists = match std::fs::symlink_metadata(platform) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", platform.display()))
        }
    };
    match (platform_exists, override_path) {
        (true, Some(_)) => bail!(
            "both {} and {POLICY_ENV} are installed; use one policy source",
            platform.display()
        ),
        (true, None) => load_installed_from(platform, cache).map(Some),
        (false, Some(path)) => load_installed_from(path, cache).map(Some),
        (false, None) => Ok(None),
    }
}

/// Reads and validates one policy file's document without resolving a remote
/// pointer. `baton policy sign` uses this for a policy to publish.
pub fn load_document(path: &Path) -> Result<Policy> {
    let (policy, _) = read_policy_file(path)?;
    Ok(policy)
}

fn read_policy_file(path: &Path) -> Result<(Policy, Vec<u8>)> {
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("policy file not found: {}", path.display()))?;
    if metadata.file_type().is_symlink() {
        bail!("policy file is a symlink: {}", path.display());
    }
    if !metadata.is_file() {
        bail!("policy path is not a regular file: {}", path.display());
    }
    if metadata.len() > MAX_POLICY_BYTES {
        bail!(
            "policy file is {} bytes; the limit is {MAX_POLICY_BYTES}",
            metadata.len()
        );
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("cannot read policy file {}", path.display()))?;
    let text = crate::text_input::decode(&bytes)
        .with_context(|| format!("invalid policy text in {}", path.display()))?;
    let policy: Policy = serde_json::from_str(&text)
        .with_context(|| format!("invalid policy JSON in {}", path.display()))?;
    validate(&policy)?;
    Ok((policy, bytes))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn loaded_policy(source: String, fingerprint: String, policy: Policy) -> LoadedPolicy {
    let allowed_providers = policy
        .limits
        .as_ref()
        .and_then(|limits| limits.allowed_providers.as_ref())
        .map(|names| {
            names
                .iter()
                .filter_map(|name| ProviderId::parse(name))
                .collect::<Vec<_>>()
        });
    let allow_configured_agents = policy
        .limits
        .as_ref()
        .and_then(|limits| limits.allow_configured_agents)
        .unwrap_or(false);
    LoadedPolicy {
        source,
        fingerprint,
        policy,
        allowed_providers,
        allow_configured_agents,
    }
}

fn loaded_local(path: &Path, bytes: &[u8], policy: Policy) -> LoadedPolicy {
    loaded_policy(path.display().to_string(), sha256_hex(bytes), policy)
}

fn loaded_remote(resolved: crate::policy_remote::ResolvedRemotePolicy) -> LoadedPolicy {
    loaded_policy(resolved.source, resolved.fingerprint, resolved.policy)
}

/// Reads and validates one policy file for `baton policy check`. A remote
/// pointer is resolved as a draft: its URL is fetched and verified, without
/// reading or writing the installed policy's saved copy.
pub fn load_from(path: &Path) -> Result<LoadedPolicy> {
    let (policy, bytes) = read_policy_file(path)?;
    if let Some(remote) = policy.remote.as_ref() {
        return match crate::policy_remote::resolve_remote_policy(remote, false, None)
            .map_err(|error| anyhow::anyhow!("remote policy {}: {error:#}", remote.url.trim()))?
        {
            crate::policy_remote::RemoteResolution::Resolved(resolved) => {
                Ok(loaded_remote(*resolved))
            }
            crate::policy_remote::RemoteResolution::Unrestricted => {
                bail!(
                    "remote policy {} is not required and cannot be checked as a draft",
                    remote.url.trim()
                )
            }
        };
    }
    Ok(loaded_local(path, &bytes, policy))
}

/// Reads a policy file for the machine policy. A remote pointer downloads and
/// verifies its document, saves the verified token, and falls back to the
/// saved copy when the URL is unusable. A pointer that is not required applies
/// itself when nothing usable is available; any other unresolvable pointer
/// refuses to load.
pub(crate) fn load_installed_from(path: &Path, cache: Option<&Path>) -> Result<LoadedPolicy> {
    let (policy, bytes) = read_policy_file(path)?;
    if let Some(remote) = policy.remote.as_ref() {
        return match crate::policy_remote::resolve_installed_remote_policy(remote, cache)
            .map_err(|error| anyhow::anyhow!("remote policy {}: {error:#}", remote.url.trim()))?
        {
            crate::policy_remote::RemoteResolution::Resolved(resolved) => {
                Ok(loaded_remote(*resolved))
            }
            crate::policy_remote::RemoteResolution::Unrestricted => {
                Ok(loaded_local(path, &bytes, policy))
            }
        };
    }
    Ok(loaded_local(path, &bytes, policy))
}

pub fn validate(policy: &Policy) -> Result<()> {
    if policy.remote.is_some() && (policy.settings.is_some() || policy.limits.is_some()) {
        bail!("a policy has either remote or its own settings and limits, not both");
    }
    if policy.schema_version != 1 {
        bail!(
            "unsupported policy schemaVersion {}; this Baton reads 1",
            policy.schema_version
        );
    }
    let organization = policy.organization.trim();
    if organization.is_empty() {
        bail!("policy organization is empty");
    }
    if organization.chars().count() > MAX_ORGANIZATION_CHARS {
        bail!("policy organization is longer than {MAX_ORGANIZATION_CHARS} characters");
    }
    if organization.chars().any(char::is_control) {
        bail!("policy organization contains a control character");
    }
    if let Some(url) = policy.support_url.as_deref() {
        let url = url.trim();
        if url.is_empty()
            || url.chars().count() > MAX_SUPPORT_URL_CHARS
            || url.chars().any(char::is_whitespace)
            || !(url.starts_with("https://") || url.starts_with("http://"))
        {
            bail!("policy supportUrl must be an http or https URL");
        }
    }
    if let Some(remote) = policy.remote.as_ref() {
        remote.validate()?;
        return Ok(());
    }
    if let Some(limits) = policy.limits.as_ref() {
        if let Some(mode) = limits.max_permission_mode.as_deref() {
            if PermissionMode::parse(mode.trim()).is_none() {
                bail!(
                    "policy maxPermissionMode {mode:?} is unknown; use plan, default, acceptEdits, or bypassPermissions"
                );
            }
        }
        if let Some(names) = limits.allowed_providers.as_ref() {
            if names.is_empty() {
                bail!("policy allowedProviders must name at least one provider");
            }
            if names.len() > 6 {
                bail!("policy allowedProviders has more than 6 entries");
            }
            let mut seen = BTreeMap::new();
            for name in names {
                let provider = ProviderId::parse(name).ok_or_else(|| {
                    anyhow::anyhow!(
                        "policy allowedProviders has unknown provider {name:?}; use claude, codex, cursor, grok, opencode, or antigravity"
                    )
                })?;
                if seen.insert(provider, ()).is_some() {
                    bail!("policy allowedProviders repeats {name:?}");
                }
            }
        } else if limits.allow_configured_agents.is_some() {
            bail!("policy allowConfiguredAgents requires allowedProviders");
        }
        if let Some(mode) = limits
            .updates
            .as_ref()
            .and_then(|updates| updates.mode.as_deref())
        {
            if !matches!(mode, "auto" | "off") {
                bail!("policy updates.mode must be auto or off");
            }
        }
        if let Some(feed_url) = limits
            .updates
            .as_ref()
            .and_then(|updates| updates.feed_url.as_deref())
        {
            crate::updater::validate_feed_url(feed_url.trim())
                .map_err(|error| anyhow::anyhow!("policy updates.feedUrl is invalid: {error}"))?;
        }
        if let Some(keymap) = limits.keymap.as_ref() {
            if !keymap.locked && keymap.bindings.is_empty() {
                bail!("policy keymap must set locked or bindings");
            }
            for action in keymap.bindings.keys() {
                if !crate::keymap::ACTIONS.contains(&action.as_str()) {
                    bail!(
                        "policy keymap binding {action:?} is unknown; use expand_diffs, command_palette, open_terminal, open_model, open_switch, open_threads, or new_thread"
                    );
                }
            }
            crate::keymap::from_config(&keymap.bindings)
                .map_err(|error| anyhow::anyhow!("policy keymap bindings are invalid: {error}"))?;
        }
    }
    for (key, setting) in policy.settings.iter().flatten() {
        if !MANAGED_SETTINGS.contains(&key.as_str()) {
            bail!(
                "policy setting {key:?} is unknown; use defaultMode, notificationsBell, scheduleMissedRun, autoMemory, or deleteOldToolCalls"
            );
        }
        match key.as_str() {
            SETTING_DEFAULT_MODE => {
                let value = setting
                    .value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("policy setting {key:?} must be a string"))?;
                if crate::types::SessionMode::parse(value).is_none() {
                    bail!("policy setting {key:?} must be single or orchestrate");
                }
            }
            SETTING_NOTIFICATIONS_BELL => {
                setting
                    .value
                    .as_bool()
                    .ok_or_else(|| anyhow::anyhow!("policy setting {key:?} must be a boolean"))?;
            }
            SETTING_SCHEDULE_MISSED_RUN => {
                let value = setting
                    .value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("policy setting {key:?} must be a string"))?;
                if !matches!(value, "coalesce" | "skip") {
                    bail!("policy setting {key:?} must be coalesce or skip");
                }
            }
            SETTING_AUTO_MEMORY => {
                setting
                    .value
                    .as_bool()
                    .ok_or_else(|| anyhow::anyhow!("policy setting {key:?} must be a boolean"))?;
            }
            SETTING_DELETE_OLD_TOOL_CALLS => {
                setting
                    .value
                    .as_bool()
                    .ok_or_else(|| anyhow::anyhow!("policy setting {key:?} must be a boolean"))?;
            }
            _ => unreachable!("known setting checked above"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, name: &str, body: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn policy_loads_an_organization_and_a_permission_cap() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "policy.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","supportUrl":"https://it.example.com/baton","limits":{"maxPermissionMode":"acceptEdits"}}"#,
        );

        let loaded = load_from(&path).unwrap();

        assert_eq!(loaded.organization(), "Example Corp");
        assert_eq!(
            loaded.max_permission_mode(),
            Some(PermissionMode::AcceptEdits)
        );
        assert!(loaded.within_cap(PermissionMode::Plan));
        assert!(loaded.within_cap(PermissionMode::Default));
        assert!(loaded.within_cap(PermissionMode::AcceptEdits));
        assert!(!loaded.within_cap(PermissionMode::BypassPermissions));
        assert_eq!(loaded.fingerprint.len(), 64);
    }

    #[test]
    fn policy_refuses_an_unknown_key_a_bad_schema_and_a_bad_cap() {
        let root = tempfile::tempdir().unwrap();
        let unknown = write(
            root.path(),
            "unknown.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{},"extra":true}"#,
        );
        assert!(load_from(&unknown)
            .unwrap_err()
            .to_string()
            .contains("invalid policy JSON"));

        let schema = write(
            root.path(),
            "schema.json",
            r#"{"schemaVersion":2,"organization":"Example Corp","limits":{}}"#,
        );
        assert!(load_from(&schema)
            .unwrap_err()
            .to_string()
            .contains("schemaVersion 2"));

        let cap = write(
            root.path(),
            "cap.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"maxPermissionMode":"root"}}"#,
        );
        assert!(load_from(&cap).unwrap_err().to_string().contains("unknown"));
    }

    #[test]
    fn policy_accepts_a_utf16_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("policy.json");
        let body = r#"{"schemaVersion":1,"organization":"Example Corp","limits":{}}"#;
        let mut bytes = vec![0xff, 0xfe];
        for unit in body.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();

        let loaded = load_from(&path).unwrap();

        assert_eq!(loaded.organization(), "Example Corp");
    }

    #[test]
    fn policy_accepts_a_locked_keymap_and_reports_it() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "keymap.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"locked":true,"bindings":{"expand_diffs":"ctrl+x"}}}}"#,
        );

        let loaded = load_from(&path).unwrap();
        let summary = loaded.summary_json();

        assert!(loaded.keymap_locked());
        assert_eq!(loaded.keymap_bindings().unwrap()["expand_diffs"], "ctrl+x");
        assert!(loaded
            .keymap_denial()
            .unwrap()
            .contains("Example Corp policy locks the keymap"));
        assert_eq!(summary["keymap"]["locked"], true);
        assert_eq!(summary["keymap"]["bindings"]["expand_diffs"], "ctrl+x");
    }

    #[test]
    fn policy_refuses_an_empty_unknown_bad_or_colliding_keymap() {
        let root = tempfile::tempdir().unwrap();
        let empty = write(
            root.path(),
            "keymap-empty.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{}}}"#,
        );
        assert!(load_from(&empty)
            .unwrap_err()
            .to_string()
            .contains("must set locked or bindings"));

        let unknown = write(
            root.path(),
            "keymap-unknown.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"locked":true,"bindings":{"future_action":"ctrl+x"}}}}"#,
        );
        assert!(load_from(&unknown)
            .unwrap_err()
            .to_string()
            .contains("unknown"));

        let reserved = write(
            root.path(),
            "keymap-reserved.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"locked":true,"bindings":{"expand_diffs":"ctrl+c"}}}}"#,
        );
        assert!(load_from(&reserved)
            .unwrap_err()
            .to_string()
            .contains("ctrl+<letter>"));

        let colliding = write(
            root.path(),
            "keymap-colliding.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"locked":true,"bindings":{"expand_diffs":"ctrl+x","command_palette":"ctrl+x"}}}}"#,
        );
        assert!(load_from(&colliding)
            .unwrap_err()
            .to_string()
            .contains("more than one action"));
    }

    #[test]
    fn policy_refuses_a_missing_empty_or_unsafe_file() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing.json");
        assert!(load_from(&missing)
            .unwrap_err()
            .to_string()
            .contains("not found"));

        let empty = write(
            root.path(),
            "empty.json",
            r#"{"schemaVersion":1,"organization":"  ","limits":{}}"#,
        );
        assert!(load_from(&empty)
            .unwrap_err()
            .to_string()
            .contains("organization is empty"));

        let url = write(
            root.path(),
            "url.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","supportUrl":"file:///tmp/x","limits":{}}"#,
        );
        assert!(load_from(&url)
            .unwrap_err()
            .to_string()
            .contains("http or https"));

        let directory = root.path().join("dir");
        std::fs::create_dir(&directory).unwrap();
        assert!(load_from(&directory)
            .unwrap_err()
            .to_string()
            .contains("not a regular file"));
    }

    #[cfg(unix)]
    #[test]
    fn policy_refuses_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let target = write(
            root.path(),
            "target.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{}}"#,
        );
        let link = root.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(load_from(&link)
            .unwrap_err()
            .to_string()
            .contains("symlink"));
    }

    #[test]
    fn policy_without_a_cap_allows_every_mode() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "open.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.max_permission_mode(), None);
        assert!(loaded.within_cap(PermissionMode::BypassPermissions));
    }

    #[test]
    fn policy_loads_locked_settings_and_summarizes_them() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "settings.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":true},"notificationsBell":{"value":true,"locked":true},"scheduleMissedRun":{"value":"skip","locked":true}},"limits":{}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.locked_string(SETTING_DEFAULT_MODE), Some("single"));
        assert_eq!(loaded.locked_bool(SETTING_NOTIFICATIONS_BELL), Some(true));
        assert_eq!(
            loaded.locked_string(SETTING_SCHEDULE_MISSED_RUN),
            Some("skip")
        );
        assert!(loaded
            .locked_setting_label(SETTING_DEFAULT_MODE, "default session mode")
            .unwrap()
            .contains("Example Corp policy locks default session mode at single"));
        let summary = loaded.summary_json();
        assert_eq!(summary["settings"]["defaultMode"]["value"], "single");
        assert_eq!(summary["settings"]["notificationsBell"]["locked"], true);
    }

    #[test]
    fn policy_refuses_an_unknown_or_bad_setting() {
        let root = tempfile::tempdir().unwrap();
        let unknown = write(
            root.path(),
            "unknown-setting.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"theme":{"value":"dark","locked":true}},"limits":{}}"#,
        );
        assert!(load_from(&unknown)
            .unwrap_err()
            .to_string()
            .contains("unknown; use defaultMode"));

        let kind = write(
            root.path(),
            "kind.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"notificationsBell":{"value":"yes","locked":true}},"limits":{}}"#,
        );
        assert!(load_from(&kind)
            .unwrap_err()
            .to_string()
            .contains("must be a boolean"));

        let value = write(
            root.path(),
            "value.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"solo","locked":true}},"limits":{}}"#,
        );
        assert!(load_from(&value)
            .unwrap_err()
            .to_string()
            .contains("single or orchestrate"));
    }

    #[test]
    fn policy_allows_only_the_named_providers_and_controls_configured_agents() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "providers.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":["codex"]}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert!(loaded
            .provider_denial(&ProviderKey::from(ProviderId::Codex))
            .is_none());
        let denied = loaded
            .provider_denial(&ProviderKey::from(ProviderId::Claude))
            .unwrap();
        assert!(denied.contains("allows codex"));
        let agent = ProviderKey::parse("my-agent").unwrap();
        assert!(loaded
            .provider_denial(&agent)
            .unwrap()
            .contains("no configured agents"));
        assert!(!loaded.configured_agents_allowed());

        let with_agents = write(
            root.path(),
            "agents.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":["codex"],"allowConfiguredAgents":true}}"#,
        );
        let loaded = load_from(&with_agents).unwrap();
        assert!(loaded.configured_agents_allowed());
        assert!(loaded.provider_denial(&agent).is_none());
        assert_eq!(loaded.allowed_provider_names().as_deref(), Some("codex"));
        let summary = loaded.summary_json();
        assert_eq!(summary["allowedProviders"][0], "codex");
        assert_eq!(summary["allowConfiguredAgents"], true);
    }

    #[test]
    fn policy_refuses_a_bad_provider_allowlist() {
        let root = tempfile::tempdir().unwrap();
        let empty = write(
            root.path(),
            "empty.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":[]}}"#,
        );
        assert!(load_from(&empty)
            .unwrap_err()
            .to_string()
            .contains("at least one provider"));

        let unknown = write(
            root.path(),
            "unknown.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":["codex","nope"]}}"#,
        );
        assert!(load_from(&unknown)
            .unwrap_err()
            .to_string()
            .contains("unknown provider"));

        let duplicate = write(
            root.path(),
            "duplicate.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":["codex","codex"]}}"#,
        );
        assert!(load_from(&duplicate)
            .unwrap_err()
            .to_string()
            .contains("repeats"));

        let orphan = write(
            root.path(),
            "orphan.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowConfiguredAgents":true}}"#,
        );
        assert!(load_from(&orphan)
            .unwrap_err()
            .to_string()
            .contains("requires allowedProviders"));
    }

    #[test]
    fn policy_loads_a_locked_auto_memory_setting() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "policy.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"autoMemory":{"value":false,"locked":true}},"limits":{}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.locked_bool(SETTING_AUTO_MEMORY), Some(false));
        assert!(loaded.setting_is_locked(SETTING_AUTO_MEMORY));
        assert_eq!(
            loaded.locked_setting_label(SETTING_AUTO_MEMORY, "auto memory"),
            Some("Example Corp policy locks auto memory at false".to_string())
        );
    }

    #[test]
    fn policy_refuses_a_non_boolean_auto_memory() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "policy.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"autoMemory":{"value":"yes"}},"limits":{}}"#,
        );
        let error = load_from(&path).unwrap_err();
        assert!(error.to_string().contains("must be a boolean"), "{error}");
    }

    #[test]
    fn policy_unlocked_settings_are_defaults() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "defaults.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":false},"notificationsBell":{"value":true,"locked":false}},"limits":{}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.setting_string(SETTING_DEFAULT_MODE), Some("single"));
        assert_eq!(loaded.setting_bool(SETTING_NOTIFICATIONS_BELL), Some(true));
        assert!(!loaded.setting_is_locked(SETTING_DEFAULT_MODE));
        assert_eq!(loaded.locked_string(SETTING_DEFAULT_MODE), None);
        assert!(loaded
            .locked_setting_label(SETTING_DEFAULT_MODE, "default session mode")
            .is_none());
        assert_eq!(
            loaded.summary_json()["settings"]["defaultMode"]["locked"],
            false
        );
    }

    #[test]
    fn policy_loads_a_locked_delete_old_tool_calls_setting() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "policy.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"deleteOldToolCalls":{"value":true,"locked":true}},"limits":{}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(
            loaded.locked_bool(SETTING_DELETE_OLD_TOOL_CALLS),
            Some(true)
        );
        assert!(loaded.setting_is_locked(SETTING_DELETE_OLD_TOOL_CALLS));
        assert_eq!(
            loaded.locked_setting_label(SETTING_DELETE_OLD_TOOL_CALLS, "delete old tool calls"),
            Some("Example Corp policy locks delete old tool calls at true".to_string())
        );
    }

    #[test]
    fn policy_refuses_a_non_boolean_delete_old_tool_calls() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "policy.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"deleteOldToolCalls":{"value":"yes"}},"limits":{}}"#,
        );
        let error = load_from(&path).unwrap_err();
        assert!(error.to_string().contains("must be a boolean"), "{error}");
    }

    #[test]
    fn policy_can_disable_remote_access() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "remote.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowRemote":false}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert!(!loaded.allow_remote());
        assert!(loaded
            .remote_denial()
            .unwrap()
            .contains("policy disables remote access"));
        assert_eq!(loaded.summary_json()["allowRemote"], false);
    }

    #[test]
    fn policy_accepts_a_local_update_feed_and_refuses_an_insecure_one() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "feed.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"updates":{"mode":"auto","feedUrl":"http://127.0.0.1:9000/manifest.json"}}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(
            loaded.update_feed_url(),
            Some("http://127.0.0.1:9000/manifest.json")
        );
        let summary = loaded.summary_json();
        assert_eq!(
            summary["updates"]["feedUrl"],
            "http://127.0.0.1:9000/manifest.json"
        );

        let bad = write(
            root.path(),
            "bad-feed.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"updates":{"feedUrl":"http://updates.example.com/manifest.json"}}}"#,
        );
        assert!(load_from(&bad)
            .unwrap_err()
            .to_string()
            .contains("http is allowed only for localhost"));
    }

    #[test]
    fn policy_can_disable_updates() {
        let root = tempfile::tempdir().unwrap();
        let path = write(
            root.path(),
            "updates.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"updates":{"mode":"off"}}}"#,
        );
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.update_mode(), "off");
        assert!(loaded
            .update_denial()
            .unwrap()
            .contains("policy disables updates"));
        assert_eq!(loaded.summary_json()["updates"]["mode"], "off");

        let bad = write(
            root.path(),
            "bad-updates.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"updates":{"mode":"sometimes"}}}"#,
        );
        assert!(load_from(&bad)
            .unwrap_err()
            .to_string()
            .contains("auto or off"));
    }

    #[test]
    fn policy_refuses_a_pointer_with_its_own_document_or_a_bad_remote() {
        let root = tempfile::tempdir().unwrap();
        let remote = r#"{"url":"https://it.example.com/baton.jwt","publicKeys":["pem"]}"#;
        let both = write(
            root.path(),
            "both.json",
            &format!(
                r#"{{"schemaVersion":1,"organization":"Example Corp","limits":{{}},"remote":{remote}}}"#
            ),
        );
        assert!(load_from(&both)
            .unwrap_err()
            .to_string()
            .contains("either remote or its own settings and limits"));
        let settings = write(
            root.path(),
            "settings.json",
            &format!(
                r#"{{"schemaVersion":1,"organization":"Example Corp","settings":{{"autoMemory":{{"value":true}}}},"remote":{remote}}}"#
            ),
        );
        assert!(load_from(&settings)
            .unwrap_err()
            .to_string()
            .contains("either remote or its own settings and limits"));
        let insecure = write(
            root.path(),
            "http.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","remote":{"url":"http://it.example.com/baton.jwt","publicKeys":["pem"]}}"#,
        );
        assert!(load_from(&insecure)
            .unwrap_err()
            .to_string()
            .contains("https"));
        let empty = write(
            root.path(),
            "empty-keys.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","remote":{"url":"https://it.example.com/baton.jwt","publicKeys":[]}}"#,
        );
        assert!(load_from(&empty)
            .unwrap_err()
            .to_string()
            .contains("at least one Ed25519 public key"));
        let blank = write(
            root.path(),
            "blank-key.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","remote":{"url":"https://it.example.com/baton.jwt","publicKeys":["  "]}}"#,
        );
        assert!(load_from(&blank)
            .unwrap_err()
            .to_string()
            .contains("empty entry"));
        let unknown = write(
            root.path(),
            "unknown.json",
            r#"{"schemaVersion":1,"organization":"Example Corp","remote":{"url":"https://it.example.com/baton.jwt","publicKeys":["pem"],"extra":true}}"#,
        );
        assert!(load_from(&unknown)
            .unwrap_err()
            .to_string()
            .contains("invalid policy JSON"));
    }

    #[test]
    fn policy_uses_the_platform_file_and_refuses_a_second_source() {
        let root = tempfile::tempdir().unwrap();
        let platform = write(
            root.path(),
            "platform.json",
            r#"{"schemaVersion":1,"organization":"Platform Corp","limits":{}}"#,
        );
        let override_path = write(
            root.path(),
            "override.json",
            r#"{"schemaVersion":1,"organization":"Override Corp","limits":{}}"#,
        );
        let loaded = load_with(&platform, None).unwrap().unwrap();
        assert_eq!(loaded.organization(), "Platform Corp");
        let loaded = load_with(&root.path().join("missing.json"), Some(&override_path))
            .unwrap()
            .unwrap();
        assert_eq!(loaded.organization(), "Override Corp");
        assert!(load_with(&platform, Some(&override_path))
            .unwrap_err()
            .to_string()
            .contains("use one policy source"));
        assert!(load_with(&root.path().join("missing.json"), None)
            .unwrap()
            .is_none());
    }
}
