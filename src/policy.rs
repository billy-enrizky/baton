//! A machine-wide managed policy. An administrator places one JSON file in the
//! platform policy path, or points BATON_POLICY_FILE at it for a portable
//! install. Baton loads it at startup, refuses an invalid or ambiguous file,
//! and enforces the permission-mode cap on every mode change.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use crate::types::PermissionMode;

pub const POLICY_ENV: &str = "BATON_POLICY_FILE";
pub const MAX_POLICY_BYTES: u64 = 64 * 1024;
const MAX_ORGANIZATION_CHARS: usize = 120;
const MAX_SUPPORT_URL_CHARS: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub schema_version: u32,
    pub organization: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_url: Option<String>,
    #[serde(default)]
    pub limits: Limits,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_permission_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPolicy {
    pub source: PathBuf,
    pub fingerprint: String,
    pub policy: Policy,
}

impl LoadedPolicy {
    pub fn organization(&self) -> &str {
        self.policy.organization.trim()
    }

    pub fn max_permission_mode(&self) -> Option<PermissionMode> {
        self.policy
            .limits
            .max_permission_mode
            .as_deref()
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

    pub fn summary_json(&self) -> serde_json::Value {
        serde_json::json!({
            "source": self.source.to_string_lossy(),
            "fingerprint": self.fingerprint,
            "organization": self.organization(),
            "supportUrl": self.policy.support_url,
            "schemaVersion": self.policy.schema_version,
            "maxPermissionMode": self.max_permission_mode().map(|mode| mode.as_str()),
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
    if let Some(path) = env_path()? {
        return load_from(&path).map(Some);
    }
    let path = platform_path();
    match std::fs::symlink_metadata(&path) {
        Ok(_) => load_from(&path).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

/// Reads and validates one policy file. `baton policy check` uses this for an
/// arbitrary path; `load` uses it for the installed source.
pub fn load_from(path: &Path) -> Result<LoadedPolicy> {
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
    let policy: Policy = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid policy JSON in {}", path.display()))?;
    validate(&policy)?;
    let fingerprint = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(LoadedPolicy {
        source: path.to_path_buf(),
        fingerprint,
        policy,
    })
}

pub fn validate(policy: &Policy) -> Result<()> {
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
    if let Some(mode) = policy.limits.max_permission_mode.as_deref() {
        if PermissionMode::parse(mode.trim()).is_none() {
            bail!(
                "policy maxPermissionMode {mode:?} is unknown; use plan, default, acceptEdits, or bypassPermissions"
            );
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
}
