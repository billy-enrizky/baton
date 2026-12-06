//! Read-only access to the public ACP Registry.
//!
//! The registry is remote data that becomes a configured agent command, so
//! every field is bounded and every package must name an exact version. The
//! first slice supports `npx` and `uvx`; binary archives need an installer and
//! stay visible with a named reason.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub const DEFAULT_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
pub const MAX_REGISTRY_BYTES: usize = 1024 * 1024;
pub const MAX_AGENTS: usize = 512;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 50;
const MAX_ID_CHARS: usize = 128;
const MAX_NAME_CHARS: usize = 160;
const MAX_VERSION_CHARS: usize = 128;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_PACKAGE_CHARS: usize = 256;
const MAX_ARGS: usize = 32;
const MAX_ARG_CHARS: usize = 512;
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(15);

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
    Binary,
}

impl Distribution {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Npx { .. } => "npx",
            Self::Uvx { .. } => "uvx",
            Self::Binary => "binary",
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
            Distribution::Binary => Err(
                "binary install is not supported yet; install the agent and add it with the agent form"
                    .to_string(),
            ),
        }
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
    binary: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawPackage {
    package: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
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
    raw.binary.as_ref().map(|_| Distribution::Binary)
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
        let response = client
            .get(parsed)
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

/// The registry URL used by the TUI. The environment override exists for
/// scripted probes; production uses the official HTTPS index.
pub fn registry_url() -> String {
    std::env::var("BATON_ACP_REGISTRY_URL").unwrap_or_else(|_| DEFAULT_REGISTRY_URL.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
          "distribution": { "binary": { "darwin-aarch64": { "archive": "https://example.com/x.tar.gz" } } }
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
        assert_eq!(index.agents[2].distribution, Distribution::Binary);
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
}
