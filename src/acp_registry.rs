//! Read-only access to the public ACP Registry.
//!
//! The registry is remote data that becomes a configured agent command, so
//! every field is bounded and every package must name an exact version. The
//! first slice supports `npx` and `uvx`; binary archives need an installer and
//! stay visible with a named reason.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
pub const REGISTRY_TOKEN_ENV: &str = "BATON_ACP_REGISTRY_TOKEN";
pub const MAX_REGISTRY_BYTES: usize = 1024 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 10_000;
pub const MAX_AGENTS: usize = 512;
pub const MAX_SEARCH_LIMIT: usize = 50;
const MAX_ID_CHARS: usize = 128;
const MAX_NAME_CHARS: usize = 160;
const MAX_VERSION_CHARS: usize = 128;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_PACKAGE_CHARS: usize = 256;
const MAX_ARGS: usize = 32;
const MAX_ARG_CHARS: usize = 512;
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(15);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Distribution {
    Npx {
        package: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Uvx {
        package: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Binary {
        targets: BTreeMap<String, BinaryTarget>,
    },
}

/// One platform's binary release. `cmd` is a relative path inside the
/// archive; `sha256` is optional in the registry but required by the installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryTarget {
    pub archive: String,
    pub cmd: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub sha256: Option<String>,
}

impl Distribution {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Npx { .. } => "npx",
            Self::Uvx { .. } => "uvx",
            Self::Binary { .. } => "binary",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub distribution: Distribution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// A verified binary extracted under `BATON_HOME/acp-registry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledBinary {
    pub directory: PathBuf,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub target: &'static str,
}

impl RegistryAgent {
    /// The command a configured agent would run. A binary distribution has no
    /// installer yet, and every package must name an exact version.
    pub fn command(&self) -> std::result::Result<RegistryCommand, String> {
        match &self.distribution {
            Distribution::Npx { package, args, env } => {
                validate_package(package, PackageKind::Npx)?;
                validate_args(args)?;
                validate_env(env)?;
                let mut command_args = vec!["-y".to_string(), package.clone()];
                command_args.extend(args.iter().cloned());
                Ok(RegistryCommand {
                    program: "npx".to_string(),
                    args: command_args,
                    env: env.clone(),
                })
            }
            Distribution::Uvx { package, args, env } => {
                validate_package(package, PackageKind::Uvx)?;
                validate_args(args)?;
                validate_env(env)?;
                let mut command_args = vec![package.clone()];
                command_args.extend(args.iter().cloned());
                Ok(RegistryCommand {
                    program: "uvx".to_string(),
                    args: command_args,
                    env: env.clone(),
                })
            }
            Distribution::Binary { .. } => Err(
                "binary agents need the installer; run `baton registry --install <id>` or use /switch and choose the agent"
                    .to_string(),
            ),
        }
    }

    /// The binary target for this machine, if the registry names one.
    pub fn binary_target(&self) -> std::result::Result<(&'static str, &BinaryTarget), String> {
        let Distribution::Binary { targets } = &self.distribution else {
            return Err("this registry agent is not a binary release".to_string());
        };
        let key = current_platform_target()?;
        let target = targets
            .get(key)
            .ok_or_else(|| format!("no binary release for {key}"))?;
        Ok((key, target))
    }

    /// Why a binary entry cannot be installed on this machine, if it cannot.
    /// The installer repeats every check; this is the picker's explanation.
    pub fn binary_problem(&self) -> std::result::Result<(&'static str, &BinaryTarget), String> {
        let (key, target) = self.binary_target()?;
        if target.sha256.is_none() {
            return Err(format!("{key} has no sha256; the installer refuses it"));
        }
        if target.archive.to_ascii_lowercase().ends_with(".zip") {
            return Err(format!(
                "{key} ships a zip; zip install is not supported yet"
            ));
        }
        if !target.archive.to_ascii_lowercase().contains(".tar.gz") {
            return Err(format!("{key} does not ship a .tar.gz archive"));
        }
        Ok((key, target))
    }

    pub fn config_name(&self) -> std::result::Result<&str, String> {
        if self.id.len() > 64 {
            return Err("registry id is longer than a configured agent name allows".to_string());
        }
        if crate::types::ProviderKey::parse(&self.id).is_none() {
            return Err("registry id is not a safe configured agent name".to_string());
        }
        Ok(&self.id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryIndex {
    pub agents: Vec<RegistryAgent>,
    pub skipped: usize,
}

#[derive(Debug, Deserialize)]
struct RawEnvelope {
    #[serde(default)]
    agents: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawAgent {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    distribution: RawDistribution,
}

#[derive(Debug, Default, Deserialize)]
struct RawDistribution {
    npx: Option<RawPackage>,
    uvx: Option<RawPackage>,
    binary: Option<BTreeMap<String, RawBinaryTarget>>,
}

#[derive(Debug, Deserialize)]
struct RawPackage {
    package: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RawBinaryTarget {
    archive: String,
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    sha256: Option<String>,
}

pub fn parse(bytes: &[u8]) -> Result<RegistryIndex> {
    if bytes.len() > MAX_REGISTRY_BYTES {
        bail!("registry is larger than {MAX_REGISTRY_BYTES} bytes");
    }
    let envelope: RawEnvelope =
        serde_json::from_slice(bytes).context("registry is not valid JSON")?;
    let mut index = RegistryIndex::default();
    let mut seen = BTreeSet::new();
    let total = envelope.agents.len();
    for value in envelope.agents.into_iter().take(MAX_AGENTS) {
        let Some(raw) = serde_json::from_value::<RawAgent>(value).ok() else {
            index.skipped += 1;
            continue;
        };
        let Some(agent) = validate_agent(raw) else {
            index.skipped += 1;
            continue;
        };
        if !seen.insert(agent.id.clone()) {
            index.skipped += 1;
            continue;
        }
        index.agents.push(agent);
    }
    index.skipped += total.saturating_sub(MAX_AGENTS);
    Ok(index)
}

fn validate_agent(raw: RawAgent) -> Option<RegistryAgent> {
    if !valid_id(&raw.id)
        || raw.name.trim().is_empty()
        || raw.name.chars().count() > MAX_NAME_CHARS
        || raw.version.trim().is_empty()
        || raw.version.chars().count() > MAX_VERSION_CHARS
        || !valid_version(&raw.version)
        || raw.description.chars().count() > MAX_DESCRIPTION_CHARS
    {
        return None;
    }
    let distribution = choose_distribution(&raw.distribution)?;
    Some(RegistryAgent {
        id: raw.id,
        name: raw.name.trim().to_string(),
        version: raw.version,
        description: raw.description,
        distribution,
    })
}

fn choose_distribution(raw: &RawDistribution) -> Option<Distribution> {
    if let Some(package) = &raw.npx {
        if validate_package(&package.package, PackageKind::Npx).is_ok()
            && validate_args(&package.args).is_ok()
            && validate_env(&package.env).is_ok()
        {
            return Some(Distribution::Npx {
                package: package.package.clone(),
                args: package.args.clone(),
                env: package.env.clone(),
            });
        }
    }
    if let Some(package) = &raw.uvx {
        if validate_package(&package.package, PackageKind::Uvx).is_ok()
            && validate_args(&package.args).is_ok()
            && validate_env(&package.env).is_ok()
        {
            return Some(Distribution::Uvx {
                package: package.package.clone(),
                args: package.args.clone(),
                env: package.env.clone(),
            });
        }
    }
    let binary = raw.binary.as_ref()?;
    let mut targets = BTreeMap::new();
    for (key, target) in binary {
        let Some(target) = validate_binary_target(key, target) else {
            continue;
        };
        targets.insert(key.clone(), target);
    }
    (!targets.is_empty()).then_some(Distribution::Binary { targets })
}

fn validate_binary_target(key: &str, raw: &RawBinaryTarget) -> Option<BinaryTarget> {
    if !valid_binary_target_key(key)
        || validate_registry_url(&raw.archive).is_err()
        || safe_relative_cmd(&raw.cmd).is_none()
        || validate_args(&raw.args).is_err()
        || validate_env(&raw.env).is_err()
    {
        return None;
    }
    let sha256 = match raw.sha256.as_deref() {
        Some(value) if is_sha256(value) => Some(value.to_ascii_lowercase()),
        Some(_) => return None,
        None => None,
    };
    Some(BinaryTarget {
        archive: raw.archive.clone(),
        cmd: safe_relative_cmd(&raw.cmd).expect("checked above"),
        args: raw.args.clone(),
        env: raw.env.clone(),
        sha256,
    })
}

fn valid_binary_target_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().count() <= 32
        && key.contains('-')
        && key
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'))
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn safe_relative_cmd(cmd: &str) -> Option<String> {
    let cmd = cmd.trim().trim_start_matches("./");
    if cmd.is_empty() || cmd.len() > 1024 || cmd.contains('\0') {
        return None;
    }
    let path = std::path::Path::new(cmd);
    if path.is_absolute() {
        return None;
    }
    for component in path.components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return None;
        }
    }
    Some(cmd.to_string())
}

/// The registry target key for the machine running Baton. Windows ARM falls
/// back to the x86_64 build, which Windows 11 can emulate.
pub fn current_platform_target() -> std::result::Result<&'static str, String> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match (os, arch) {
        ("macos", "aarch64") => Ok("darwin-aarch64"),
        ("macos", "x86_64") => Ok("darwin-x86_64"),
        ("linux", "aarch64") => Ok("linux-aarch64"),
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        ("windows", "aarch64") => Ok("windows-x86_64"),
        _ => Err(format!("no ACP Registry binary target for {os}-{arch}")),
    }
}

fn valid_id(id: &str) -> bool {
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
        return false;
    }
    let mut characters = id.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && characters.all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-')
        })
}

fn valid_version(version: &str) -> bool {
    let mut characters = version.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphanumeric())
        && characters.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-'))
}

#[derive(Debug, Clone, Copy)]
enum PackageKind {
    Npx,
    Uvx,
}

fn validate_package(package: &str, kind: PackageKind) -> std::result::Result<(), String> {
    if package.is_empty() || package.chars().count() > MAX_PACKAGE_CHARS {
        return Err("package spec is empty or too long".to_string());
    }
    let (name, version) = match kind {
        PackageKind::Npx => {
            let Some((name, version)) = package.rsplit_once('@') else {
                return Err("npx package must name an exact version".to_string());
            };
            (name, version)
        }
        PackageKind::Uvx => {
            if let Some((name, version)) = package.rsplit_once("==") {
                (name, version)
            } else if let Some((name, version)) = package.rsplit_once('@') {
                (name, version)
            } else {
                return Err("uvx package must name an exact version".to_string());
            }
        }
    };
    let version = version.strip_prefix('v').unwrap_or(version);
    if name.trim().is_empty() || !valid_exact_version(version) {
        return Err("registry package must name an exact version".to_string());
    }
    Ok(())
}

fn valid_exact_version(version: &str) -> bool {
    let mut parts = version.split(['.', '-', '+']);
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && !patch.is_empty()
        && major.chars().all(|ch| ch.is_ascii_digit())
        && minor.chars().all(|ch| ch.is_ascii_digit())
        && patch.chars().all(|ch| ch.is_ascii_digit())
}

fn validate_args(args: &[String]) -> std::result::Result<(), String> {
    if args.len() > MAX_ARGS {
        return Err(format!("registry entry has more than {MAX_ARGS} arguments"));
    }
    for arg in args {
        if arg.chars().count() > MAX_ARG_CHARS || arg.contains('\0') {
            return Err("registry argument is too long or contains NUL".to_string());
        }
    }
    Ok(())
}

fn validate_env(env: &BTreeMap<String, String>) -> std::result::Result<(), String> {
    for (name, value) in env {
        if !crate::config::is_safe_environment_name(name) {
            return Err(format!("registry environment name {name:?} is invalid"));
        }
        if !crate::config::is_safe_environment_value(value) {
            return Err(format!("registry environment value for {name} is invalid"));
        }
    }
    Ok(())
}

pub fn validate_registry_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url).context("registry URL is invalid")?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => {
            Ok(parsed)
        }
        _ => bail!("registry URL must use https (http is allowed only for localhost)"),
    }
}

pub fn fetch(url: &str) -> Result<RegistryIndex> {
    let token = std::env::var(REGISTRY_TOKEN_ENV)
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty());
    fetch_with_token(url, token.as_deref())
}

/// Fetches the index with an optional bearer token. The token is sent only to
/// the validated registry URL, and redirects stay disabled so it cannot leak
/// to another host.
pub fn fetch_with_token(url: &str, token: Option<&str>) -> Result<RegistryIndex> {
    let parsed = validate_registry_url(url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the registry runtime")?;
    runtime.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(REGISTRY_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the registry client")?;
        let mut request = client.get(parsed);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = request
            .send()
            .await
            .context("cannot reach the ACP Registry")?;
        if !response.status().is_success() {
            bail!("ACP Registry returned {}", response.status());
        }
        if let Some(length) = response.content_length() {
            if length > MAX_REGISTRY_BYTES as u64 {
                bail!("ACP Registry is larger than {MAX_REGISTRY_BYTES} bytes");
            }
        }
        let bytes = response
            .bytes()
            .await
            .context("cannot read the ACP Registry response")?;
        parse(&bytes)
    })
}

pub fn search<'a>(
    agents: &'a [RegistryAgent],
    query: &str,
    limit: usize,
) -> Vec<&'a RegistryAgent> {
    search_indices(agents, query, limit)
        .into_iter()
        .filter_map(|index| agents.get(index))
        .collect()
}

/// Search results as indices into the input, for a picker that owns the rows.
pub fn search_indices(agents: &[RegistryAgent], query: &str, limit: usize) -> Vec<usize> {
    let limit = limit.clamp(1, MAX_SEARCH_LIMIT);
    let query = query.trim().to_ascii_lowercase();
    let mut matches: Vec<(u8, usize)> = agents
        .iter()
        .enumerate()
        .filter_map(|(index, agent)| {
            let id = agent.id.to_ascii_lowercase();
            let name = agent.name.to_ascii_lowercase();
            let description = agent.description.to_ascii_lowercase();
            let rank = if query.is_empty() || id == query {
                0
            } else if id.starts_with(&query) {
                1
            } else if name.starts_with(&query) {
                2
            } else if id.contains(&query) {
                3
            } else if name.contains(&query) {
                4
            } else if description.contains(&query) {
                5
            } else {
                return None;
            };
            Some((rank, index))
        })
        .collect();
    matches.sort_by(|(left_rank, left_index), (right_rank, right_index)| {
        let left = &agents[*left_index];
        let right = &agents[*right_index];
        left_rank
            .cmp(right_rank)
            .then_with(|| {
                left.name
                    .to_ascii_lowercase()
                    .cmp(&right.name.to_ascii_lowercase())
            })
            .then_with(|| left.id.cmp(&right.id))
    });
    matches
        .into_iter()
        .take(limit)
        .map(|(_, index)| index)
        .collect()
}

/// Download, verify, and extract one binary target. The caller can run this
/// on a worker thread; nothing here touches the TUI event loop.
pub fn install(agent: &RegistryAgent, home: &Path) -> Result<InstalledBinary> {
    let _ = agent.config_name().map_err(anyhow::Error::msg)?;
    let (target_key, target) = agent.binary_target().map_err(anyhow::Error::msg)?;
    let sha = target
        .sha256
        .as_deref()
        .context("registry binary target has no sha256; refusing to install")?;
    let archive_name = target.archive.to_ascii_lowercase();
    if archive_name.ends_with(".zip") {
        bail!("registry binary target ships a zip; zip install is not supported");
    }
    if !archive_name.ends_with(".tar.gz") {
        bail!("registry binary target must be a .tar.gz archive");
    }
    let bytes = download_archive(&target.archive)?;
    let actual = sha256_hex(&bytes);
    if actual != sha {
        bail!("archive sha256 mismatch: expected {sha}, got {actual}");
    }
    extract_and_stage(agent, home, target_key, target, &bytes)
}

/// Install one binary agent and add it to `config.json`. If the config write
/// fails, remove exactly the staged directory so a failed add leaves no
/// half-installed agent behind.
pub fn install_configured(agent: &RegistryAgent, home: &Path) -> Result<InstalledBinary> {
    let name = agent.config_name().map_err(anyhow::Error::msg)?;
    let key = crate::types::ProviderKey::parse(name)
        .ok_or_else(|| anyhow::anyhow!("registry id is not a safe configured agent name"))?;
    if crate::config::configured_agents(home)?.contains_key(&key) {
        bail!("agent {name} already exists");
    }
    let installed = install(agent, home)?;
    let command = installed
        .program
        .to_str()
        .context("installed binary path is not valid UTF-8")?;
    if let Err(error) = crate::config::add_configured_agent_with_env(
        home,
        name,
        command,
        installed.args.clone(),
        installed.env.clone(),
        None,
    ) {
        let _ = fs::remove_dir_all(&installed.directory);
        return Err(error);
    }
    Ok(installed)
}

fn download_archive(url: &str) -> Result<Vec<u8>> {
    use futures::StreamExt;
    let parsed = validate_registry_url(url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the registry download runtime")?;
    runtime.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(ARCHIVE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the registry download client")?;
        let mut current = parsed;
        let mut seen = BTreeSet::new();
        seen.insert(current.as_str().to_string());
        let response = loop {
            if seen.len() > 6 {
                bail!("registry archive redirected too many times");
            }
            let response = client
                .get(current.clone())
                .send()
                .await
                .map_err(|error| anyhow::anyhow!("cannot reach the ACP Registry archive: {error:#}"))?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .context("registry archive redirect has no Location header")?;
                let next = current
                    .join(location)
                    .context("registry archive redirect has an invalid URL")?;
                if validate_registry_url(next.as_str()).is_err() {
                    bail!(
                        "registry archive redirect must use https (http is allowed only for localhost)"
                    );
                }
                if !seen.insert(next.as_str().to_string()) {
                    bail!("registry archive redirect loop");
                }
                current = next;
                continue;
            }
            if !response.status().is_success() {
                bail!("ACP Registry archive returned {}", response.status());
            }
            break response;
        };
        if let Some(length) = response.content_length() {
            if length > MAX_ARCHIVE_BYTES as u64 {
                bail!("ACP Registry archive is larger than {MAX_ARCHIVE_BYTES} bytes");
            }
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("cannot read the ACP Registry archive")?;
            if bytes.len().saturating_add(chunk.len()) > MAX_ARCHIVE_BYTES {
                bail!("ACP Registry archive is larger than {MAX_ARCHIVE_BYTES} bytes");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn extract_and_stage(
    agent: &RegistryAgent,
    home: &Path,
    target_key: &'static str,
    target: &BinaryTarget,
    bytes: &[u8],
) -> Result<InstalledBinary> {
    let parent = home
        .join("acp-registry")
        .join(&agent.id)
        .join(&agent.version);
    let final_dir = parent.join(target_key);
    if final_dir.exists() {
        bail!("binary already installed at {}", final_dir.display());
    }
    fs::create_dir_all(&parent).context("create the ACP Registry install directory")?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let staging = parent.join(format!(".install-{}-{stamp}", std::process::id()));
    fs::create_dir(&staging).context("create the ACP Registry staging directory")?;
    if let Err(error) = extract_tar_gz(bytes, &staging, target) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    if final_dir.exists() {
        let _ = fs::remove_dir_all(&staging);
        bail!("binary already installed at {}", final_dir.display());
    }
    if let Err(error) = fs::rename(&staging, &final_dir) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error).context("move the ACP Registry binary into place");
    }
    Ok(InstalledBinary {
        directory: final_dir.clone(),
        program: final_dir.join(safe_relative_cmd(&target.cmd).expect("validated target command")),
        args: target.args.clone(),
        env: target.env.clone(),
        target: target_key,
    })
}

fn extract_tar_gz(bytes: &[u8], staging: &Path, target: &BinaryTarget) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let staging_root = staging
        .canonicalize()
        .context("canonicalize the ACP Registry staging directory")?;
    let mut entry_count = 0usize;
    let mut extracted_bytes = 0u64;
    for entry in archive.entries().context("read the binary archive")? {
        let mut entry = entry.context("read a binary archive entry")?;
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            bail!("binary archive has more than {MAX_ARCHIVE_ENTRIES} entries");
        }
        let entry_type = entry.header().entry_type();
        if !(entry_type.is_file() || entry_type.is_dir()) {
            bail!("binary archive contains an unsupported entry type");
        }
        let raw_path = entry.path().context("read a binary archive path")?;
        let relative = safe_archive_path(&raw_path)
            .with_context(|| format!("binary archive path {:?} is unsafe", raw_path))?;
        let destination = staging.join(&relative);
        if !destination.starts_with(staging) {
            bail!(
                "binary archive path {:?} escapes the staging directory",
                raw_path
            );
        }
        let size = entry.size();
        extracted_bytes = extracted_bytes
            .checked_add(size)
            .context("binary archive size overflow")?;
        if extracted_bytes > MAX_EXTRACTED_BYTES {
            bail!("binary archive expands beyond {MAX_EXTRACTED_BYTES} bytes");
        }
        if entry_type.is_dir() {
            fs::create_dir_all(&destination).context("create an archive directory")?;
            set_archive_permissions(&destination, entry.header().mode().ok(), true)?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).context("create an archive parent directory")?;
        }
        entry
            .unpack(&destination)
            .with_context(|| format!("extract archive file {relative:?}"))?;
        set_archive_permissions(&destination, entry.header().mode().ok(), false)?;
    }
    let cmd_relative = safe_relative_cmd(&target.cmd)
        .ok_or_else(|| anyhow::anyhow!("registry binary command is unsafe"))?;
    let program = staging.join(cmd_relative);
    let program_canonical = program
        .canonicalize()
        .with_context(|| format!("binary archive does not contain {:?}", target.cmd))?;
    if !program_canonical.starts_with(&staging_root) {
        bail!(
            "binary archive command {:?} escapes the staging directory",
            target.cmd
        );
    }
    if !program_canonical.is_file() {
        bail!("binary archive command {:?} is not a file", target.cmd);
    }
    make_executable(&program_canonical)?;
    Ok(())
}

fn safe_archive_path(path: &Path) -> Result<PathBuf> {
    let text = path.as_os_str().to_string_lossy();
    if text.is_empty() || text.len() > 4096 || text.contains('\0') {
        bail!("path is empty, too long, or contains NUL");
    }
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => relative.push(part),
            std::path::Component::CurDir => {}
            _ => bail!("path must be relative and must not contain '..'"),
        }
    }
    if relative.as_os_str().is_empty() {
        bail!("path has no file name");
    }
    Ok(relative)
}

fn set_archive_permissions(path: &Path, mode: Option<u32>, directory: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = mode
            .filter(|mode| *mode != 0)
            .unwrap_or(if directory { 0o755 } else { 0o644 });
        let mode = if directory {
            (mode & 0o755) | 0o700
        } else {
            mode & 0o755
        };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("set archive permissions on {}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode, directory);
    Ok(())
}

fn make_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)
            .context("read the installed binary permissions")?
            .permissions();
        permissions.set_mode(permissions.mode() | 0o111);
        fs::set_permissions(path, permissions).context("mark the installed binary executable")?;
    }
    Ok(())
}

/// The registry URL used by the TUI. The environment override exists for
/// scripted probes; production uses the official HTTPS index.
pub fn registry_url() -> String {
    std::env::var("BATON_ACP_REGISTRY_URL").unwrap_or_else(|_| DEFAULT_REGISTRY_URL.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const FIXTURE: &str = r#"{
      "version": "1.0.0",
      "agents": [
        {
          "id": "alpha-acp",
          "name": "Alpha",
          "version": "1.2.3",
          "description": "An alpha agent",
          "distribution": { "npx": { "package": "alpha@1.2.3", "args": ["--acp"] } }
        },
        {
          "id": "beta",
          "name": "Beta",
          "version": "0.4.0",
          "description": "A beta agent",
          "distribution": { "uvx": { "package": "beta==0.4.0" } }
        },
        {
          "id": "binary-only",
          "name": "Binary Only",
          "version": "2.0.0",
          "distribution": { "binary": { "darwin-aarch64": { "archive": "https://example.com/x.tar.gz", "cmd": "./agent", "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" } } }
        },
        {
          "id": "Bad Id",
          "name": "Bad",
          "version": "1.0.0",
          "distribution": { "npx": { "package": "bad@1.0.0" } }
        },
        {
          "id": "bad-package",
          "name": "Bad package",
          "version": "1.0.0",
          "distribution": { "npx": { "package": "bad" } }
        },
        {
          "id": "alpha-acp",
          "name": "Duplicate",
          "version": "1.0.0",
          "distribution": { "npx": { "package": "dup@1.0.0" } }
        }
      ]
    }"#;

    #[test]
    fn parses_valid_agents_and_skips_invalid_or_duplicate_rows() {
        let index = parse(FIXTURE.as_bytes()).unwrap();
        assert_eq!(index.agents.len(), 3);
        assert_eq!(index.skipped, 3);
        assert_eq!(index.agents[0].id, "alpha-acp");
        assert_eq!(index.agents[0].distribution.label(), "npx");
        assert_eq!(index.agents[1].id, "beta");
        assert_eq!(index.agents[1].distribution.label(), "uvx");
        assert_eq!(index.agents[2].distribution.label(), "binary");
    }

    #[test]
    fn builds_exact_npx_and_uvx_commands() {
        let index = parse(FIXTURE.as_bytes()).unwrap();
        let alpha = index
            .agents
            .iter()
            .find(|agent| agent.id == "alpha-acp")
            .unwrap();
        let command = alpha.command().unwrap();
        assert_eq!(command.program, "npx");
        assert_eq!(command.args, vec!["-y", "alpha@1.2.3", "--acp"]);
        let beta = index
            .agents
            .iter()
            .find(|agent| agent.id == "beta")
            .unwrap();
        let command = beta.command().unwrap();
        assert_eq!(command.program, "uvx");
        assert_eq!(command.args, vec!["beta==0.4.0"]);
        assert!(index
            .agents
            .iter()
            .find(|agent| agent.id == "binary-only")
            .unwrap()
            .command()
            .is_err());
    }

    #[test]
    fn refuses_floating_package_versions_and_unsafe_names() {
        assert!(validate_package("alpha@1.2.3", PackageKind::Npx).is_ok());
        assert!(validate_package("@scope/alpha@1.2.3", PackageKind::Npx).is_ok());
        assert!(validate_package("alpha@latest", PackageKind::Npx).is_err());
        assert!(validate_package("alpha@1.2", PackageKind::Npx).is_err());
        assert!(validate_package("alpha@1.2.3-beta.1", PackageKind::Npx).is_ok());
        assert!(validate_package("beta==0.4.0", PackageKind::Uvx).is_ok());
        assert!(validate_package("beta@0.4.0", PackageKind::Uvx).is_ok());
        assert!(validate_package("beta", PackageKind::Uvx).is_err());
        assert!(!valid_id("../bad"));
        assert!(!valid_id("Upper"));
        assert!(valid_id("amp-acp"));
    }

    #[test]
    fn search_ranks_exact_id_prefix_name_and_description() {
        let index = parse(FIXTURE.as_bytes()).unwrap();
        let results = search(&index.agents, "alpha", 10);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "alpha-acp");
        let results = search(&index.agents, "beta", 10);
        assert_eq!(results[0].id, "beta");
        let results = search(&index.agents, "agent", 10);
        assert_eq!(results.len(), 2);
        let results = search(&index.agents, "", 2);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].name, "Alpha");
        assert_eq!(results[1].name, "Beta");
        let indices = search_indices(&index.agents, "alpha", 10);
        assert_eq!(indices.len(), 1);
        assert_eq!(index.agents[indices[0]].id, "alpha-acp");
    }

    #[test]
    fn registry_url_requires_https_except_localhost() {
        assert!(validate_registry_url(DEFAULT_REGISTRY_URL).is_ok());
        assert!(validate_registry_url("http://127.0.0.1:9/registry.json").is_ok());
        assert!(validate_registry_url("http://localhost:9/registry.json").is_ok());
        assert!(validate_registry_url("http://example.com/registry.json").is_err());
        assert!(validate_registry_url("file:///tmp/registry.json").is_err());
    }

    #[test]
    fn fetch_reads_a_local_registry_and_refuses_an_oversized_body() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        fn serve_once(
            body: &'static str,
            declared_length: usize,
        ) -> (String, thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {declared_length}\r\nConnection: close\r\n\r\n{body}"
                );
                let _ = stream.write_all(response.as_bytes());
            });
            (format!("http://{address}/registry.json"), handle)
        }

        let (url, server) = serve_once(FIXTURE, FIXTURE.len());
        let index = fetch(&url).unwrap();
        assert_eq!(index.agents.len(), 3);
        server.join().unwrap();

        let (url, server) = serve_once("", MAX_REGISTRY_BYTES + 1);
        assert!(fetch(&url).is_err());
        server.join().unwrap();
    }

    #[test]
    fn fetch_sends_a_bearer_token_only_when_configured() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        fn serve(required: Option<&'static str>) -> (String, thread::JoinHandle<bool>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
                let authorized = required.is_none_or(|token| {
                    request.contains(&format!(
                        "authorization: bearer {}",
                        token.to_ascii_lowercase()
                    ))
                });
                let (status, body) = if authorized {
                    ("200 OK", FIXTURE)
                } else {
                    ("401 Unauthorized", "")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                authorized
            });
            (format!("http://{address}/registry.json"), handle)
        }

        let (url, server) = serve(Some("probe-token"));
        let index = fetch_with_token(&url, Some("probe-token")).unwrap();
        assert_eq!(index.agents.len(), 3);
        assert!(server.join().unwrap());

        let (url, server) = serve(Some("probe-token"));
        assert!(fetch_with_token(&url, None).is_err());
        assert!(!server.join().unwrap());

        let (url, server) = serve(None);
        assert!(fetch_with_token(&url, None).is_ok());
        assert!(server.join().unwrap());
    }

    fn tar_gz(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, data, mode) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(*mode);
            header.set_cksum();
            builder.append_data(&mut header, path, *data).unwrap();
        }
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    fn tar_gz_with_symlink() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_cksum();
        builder
            .append_link(&mut header, "bin/link", "../escape")
            .unwrap();
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    fn serve_bytes_once(bytes: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&bytes);
        });
        (format!("http://{address}/agent.tar.gz"), handle)
    }

    fn serve_redirect_once(location: String) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(response.as_bytes());
        });
        (format!("http://{address}/agent.tar.gz"), handle)
    }

    fn binary_agent(archive: String, sha: Option<String>, cmd: &str) -> RegistryAgent {
        let key = current_platform_target().unwrap();
        let mut targets = BTreeMap::new();
        targets.insert(
            key.to_string(),
            BinaryTarget {
                archive,
                cmd: cmd.to_string(),
                args: vec!["--acp".to_string()],
                env: BTreeMap::from([("TOKEN".to_string(), "value".to_string())]),
                sha256: sha,
            },
        );
        RegistryAgent {
            id: "binary-agent".to_string(),
            name: "Binary Agent".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            distribution: Distribution::Binary { targets },
        }
    }

    #[test]
    fn parses_binary_targets_and_skips_invalid_targets() {
        let key = current_platform_target().unwrap();
        let sha = "a".repeat(64);
        let fixture = format!(
            r#"{{"agents":[{{"id":"binary-agent","name":"Binary","version":"1.0.0","distribution":{{"binary":{{"{key}":{{"archive":"https://example.com/agent.tar.gz","cmd":"./bin/agent","args":["--acp"],"env":{{"TOKEN":"value"}},"sha256":"{sha}"}},"Bad Key":{{"archive":"https://example.com/other.tar.gz","cmd":"./other","sha256":"{sha}"}}}}}}}}]}}"#
        );
        let index = parse(fixture.as_bytes()).unwrap();
        assert_eq!(index.agents.len(), 1);
        let Distribution::Binary { targets } = &index.agents[0].distribution else {
            panic!("expected a binary distribution");
        };
        assert_eq!(targets.len(), 1);
        let target = targets.get(key).unwrap();
        assert_eq!(target.archive, "https://example.com/agent.tar.gz");
        assert_eq!(target.cmd, "bin/agent");
        assert_eq!(target.args, ["--acp"]);
        assert_eq!(target.env.get("TOKEN").map(String::as_str), Some("value"));
        assert_eq!(target.sha256.as_deref(), Some(sha.as_str()));
    }

    #[test]
    fn binary_problem_names_missing_sha_zip_and_wrong_archive() {
        let key = current_platform_target().unwrap();
        let make = |archive: &str, sha: Option<String>| {
            let mut targets = BTreeMap::new();
            targets.insert(
                key.to_string(),
                BinaryTarget {
                    archive: archive.to_string(),
                    cmd: "bin/agent".to_string(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    sha256: sha,
                },
            );
            RegistryAgent {
                id: "binary-agent".to_string(),
                name: "Binary Agent".to_string(),
                version: "1.0.0".to_string(),
                description: String::new(),
                distribution: Distribution::Binary { targets },
            }
        };
        assert!(make("https://example.com/a.tar.gz", None)
            .binary_problem()
            .unwrap_err()
            .contains("no sha256"));
        assert!(make("https://example.com/a.zip", Some("a".repeat(64)))
            .binary_problem()
            .unwrap_err()
            .contains("zip"));
        assert!(make("https://example.com/a.tar.xz", Some("a".repeat(64)))
            .binary_problem()
            .unwrap_err()
            .contains(".tar.gz"));
    }

    #[test]
    fn safe_relative_cmd_rejects_absolute_parent_and_nul() {
        assert_eq!(
            safe_relative_cmd("./bin/agent"),
            Some("bin/agent".to_string())
        );
        assert!(safe_relative_cmd("/bin/agent").is_none());
        assert!(safe_relative_cmd("../agent").is_none());
        assert!(safe_relative_cmd("bin/../../agent").is_none());
        assert!(safe_relative_cmd("bin/agent\0").is_none());
    }

    #[test]
    fn install_downloads_verifies_and_extracts_a_tar_gz() {
        let archive = tar_gz(&[
            ("bin/agent", b"#!/bin/sh\necho ok\n", 0o644),
            ("README", b"hello", 0o644),
        ]);
        let sha = sha256_hex(&archive);
        let (url, server) = serve_bytes_once(archive);
        let home = tempfile::tempdir().unwrap();
        let agent = binary_agent(url, Some(sha), "bin/agent");
        let installed = install(&agent, home.path()).unwrap();
        assert!(installed.program.is_file());
        assert_eq!(installed.target, current_platform_target().unwrap());
        assert_eq!(installed.args, ["--acp"]);
        assert_eq!(
            installed.env.get("TOKEN").map(String::as_str),
            Some("value")
        );
        assert!(installed.directory.starts_with(home.path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&installed.program)
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "the command is executable");
        }
        server.join().unwrap();
    }

    #[test]
    fn install_follows_a_validated_archive_redirect() {
        let archive = tar_gz(&[("bin/agent", b"#!/bin/sh\n", 0o755)]);
        let sha = sha256_hex(&archive);
        let (archive_url, archive_server) = serve_bytes_once(archive);
        let (redirect_url, redirect_server) = serve_redirect_once(archive_url);
        let home = tempfile::tempdir().unwrap();
        let agent = binary_agent(redirect_url, Some(sha), "bin/agent");
        let installed = install(&agent, home.path()).unwrap();
        assert!(installed.program.is_file());
        redirect_server.join().unwrap();
        archive_server.join().unwrap();
    }

    #[test]
    fn install_refuses_an_insecure_archive_redirect() {
        let (redirect_url, redirect_server) =
            serve_redirect_once("http://example.com/agent.tar.gz".to_string());
        let home = tempfile::tempdir().unwrap();
        let agent = binary_agent(redirect_url, Some("a".repeat(64)), "bin/agent");
        let error = install(&agent, home.path()).unwrap_err().to_string();
        assert!(error.contains("redirect must use https"), "{error}");
        redirect_server.join().unwrap();
    }

    #[test]
    fn install_refuses_a_sha_mismatch_before_extracting() {
        let archive = tar_gz(&[("bin/agent", b"#!/bin/sh\n", 0o755)]);
        let (url, server) = serve_bytes_once(archive);
        let home = tempfile::tempdir().unwrap();
        let agent = binary_agent(url, Some("0".repeat(64)), "bin/agent");
        let error = install(&agent, home.path()).unwrap_err().to_string();
        assert!(error.contains("sha256 mismatch"), "{error}");
        assert!(!home.path().join("acp-registry").exists());
        server.join().unwrap();
    }

    #[test]
    fn safe_archive_path_rejects_parent_absolute_and_empty_paths() {
        assert_eq!(
            safe_archive_path(Path::new("./bin/agent")).unwrap(),
            PathBuf::from("bin/agent")
        );
        for path in ["../escape", "/etc/passwd", "", "."] {
            assert!(safe_archive_path(Path::new(path)).is_err(), "{path}");
        }
    }

    #[test]
    fn install_refuses_a_symlink_and_a_missing_command() {
        let cases = [
            (tar_gz_with_symlink(), "unsupported entry type"),
            (tar_gz(&[("README", b"hello", 0o644)]), "does not contain"),
        ];
        for (archive, expected) in cases {
            let sha = sha256_hex(&archive);
            let (url, server) = serve_bytes_once(archive);
            let home = tempfile::tempdir().unwrap();
            let agent = binary_agent(url, Some(sha), "bin/agent");
            let error = install(&agent, home.path()).unwrap_err().to_string();
            assert!(error.contains(expected), "{expected}: {error}");
            assert!(!home
                .path()
                .join("acp-registry/binary-agent/1.0.0")
                .join(current_platform_target().unwrap())
                .exists());
            server.join().unwrap();
        }
    }

    #[test]
    fn install_configured_writes_the_agent_and_rolls_back_a_duplicate() {
        let archive = tar_gz(&[("bin/agent", b"#!/bin/sh\n", 0o755)]);
        let sha = sha256_hex(&archive);
        let (url, server) = serve_bytes_once(archive);
        let home = tempfile::tempdir().unwrap();
        let agent = binary_agent(url, Some(sha), "bin/agent");
        let installed = install_configured(&agent, home.path()).unwrap();
        let agents = crate::config::configured_agents(home.path()).unwrap();
        let saved = agents
            .get(&crate::types::ProviderKey::parse("binary-agent").unwrap())
            .unwrap();
        assert_eq!(saved.command, installed.program.to_string_lossy());
        assert_eq!(saved.args, installed.args);
        assert_eq!(saved.env, installed.env);
        let error = install_configured(&agent, home.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("already exists"), "{error}");
        assert!(installed.directory.exists());
        server.join().unwrap();
    }
}
