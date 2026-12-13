//! Remote skill registry: a small JSON index of versioned, SHA-256 pinned
//! skill archives. Install verifies the index URL, the archive digest, and
//! every archive path before copying the skill into a project or global root.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const REGISTRY_URL_ENV: &str = "BATON_SKILLS_REGISTRY_URL";
pub const MAX_INDEX_BYTES: usize = 1024 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;
pub const MAX_SKILLS: usize = 512;
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(15);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrySkill {
    pub name: String,
    pub version: String,
    pub description: String,
    pub archive: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryIndex {
    pub skills: Vec<RegistrySkill>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub path: PathBuf,
    pub already: bool,
    pub updated: bool,
    pub version: String,
}

#[derive(Deserialize)]
struct IndexFile {
    #[serde(default)]
    skills: Vec<SkillEntry>,
}

#[derive(Deserialize)]
struct SkillEntry {
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    archive: String,
    sha256: String,
}

pub fn default_url() -> Option<String> {
    std::env::var(REGISTRY_URL_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn validate_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url).context("skill registry URL is invalid")?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "::1")) => {
            Ok(parsed)
        }
        _ => bail!("skill registry URL must use https (http is allowed only for localhost)"),
    }
}

pub fn fetch(url: &str) -> Result<RegistryIndex> {
    let parsed = validate_url(url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the skill registry runtime")?;
    runtime.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(REGISTRY_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the skill registry client")?;
        let response = client
            .get(parsed)
            .send()
            .await
            .context("cannot reach the skill registry")?;
        if !response.status().is_success() {
            bail!("skill registry returned {}", response.status());
        }
        if let Some(length) = response.content_length() {
            if length > MAX_INDEX_BYTES as u64 {
                bail!("skill registry is larger than {MAX_INDEX_BYTES} bytes");
            }
        }
        let bytes = response
            .bytes()
            .await
            .context("cannot read the skill registry response")?;
        parse(&bytes)
    })
}

pub fn parse(bytes: &[u8]) -> Result<RegistryIndex> {
    let file: IndexFile =
        serde_json::from_slice(bytes).context("skill registry is not valid JSON")?;
    if file.skills.len() > MAX_SKILLS {
        bail!("skill registry has more than {MAX_SKILLS} skills");
    }
    let mut skills = Vec::with_capacity(file.skills.len());
    let mut seen = std::collections::BTreeSet::new();
    for entry in file.skills {
        let name = entry.name.trim().to_string();
        if !crate::skills::is_safe_skill_name(&name) {
            continue;
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        let version = entry.version.trim().to_string();
        if version.is_empty() || version.chars().count() > 64 {
            continue;
        }
        let description = entry
            .description
            .trim()
            .chars()
            .take(160)
            .collect::<String>();
        if validate_url(entry.archive.trim()).is_err() {
            continue;
        }
        let sha256 = entry.sha256.trim().to_ascii_lowercase();
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        skills.push(RegistrySkill {
            name,
            version,
            description,
            archive: entry.archive.trim().to_string(),
            sha256,
        });
    }
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(RegistryIndex { skills })
}

/// Rank an exact name first, then a prefix, then a description or name match.
pub fn search<'a>(index: &'a RegistryIndex, query: &str) -> Vec<&'a RegistrySkill> {
    let query = query.trim().to_ascii_lowercase();
    let mut matches = index
        .skills
        .iter()
        .filter_map(|skill| {
            let name = skill.name.to_ascii_lowercase();
            let score = if query.is_empty() {
                3
            } else if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if name.contains(&query)
                || skill.description.to_ascii_lowercase().contains(&query)
            {
                2
            } else {
                return None;
            };
            Some((score, skill.name.clone(), skill))
        })
        .collect::<Vec<_>>();
    matches.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));
    matches.into_iter().map(|(_, _, skill)| skill).collect()
}

pub fn install(
    home: &Path,
    skill: &RegistrySkill,
    harness: &str,
    project: Option<&Path>,
    update: bool,
) -> Result<InstallOutcome> {
    if !matches!(harness, "claude" | "codex") {
        bail!("skill harness must be claude or codex");
    }
    if update && project.is_none() {
        bail!("--update requires --project");
    }
    if !crate::skills::is_safe_skill_name(&skill.name) {
        bail!("registry skill name cannot be installed");
    }
    let bytes = download_archive(&skill.archive)?;
    let actual = sha256_hex(&bytes);
    if actual != skill.sha256 {
        bail!("skill archive checksum mismatch");
    }
    let staging = home.join("skills-registry").join(format!(
        "{}-{}",
        skill.name,
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&staging)
        .with_context(|| format!("cannot create skill staging {}", staging.display()))?;
    let result = (|| {
        let unpack = staging.join("unpack");
        std::fs::create_dir(&unpack)?;
        extract_tar_gz(&bytes, &unpack)?;
        let root = find_skill_root(&unpack)?;
        let source_parent = staging.join("source");
        std::fs::create_dir(&source_parent)?;
        let source = source_parent.join(&skill.name);
        std::fs::rename(&root, &source).with_context(|| {
            format!("cannot stage skill {} from {}", skill.name, root.display())
        })?;
        let mode = if update {
            crate::skills::SkillInstallMode::Update
        } else {
            crate::skills::SkillInstallMode::Install
        };
        let (path, already, updated) = match project {
            Some(project) => match crate::skills::install_skill(project, &source, harness, mode)? {
                crate::skills::SkillInstallOutcome::Installed {
                    destination,
                    updated,
                } => (destination, false, updated),
                crate::skills::SkillInstallOutcome::AlreadyInstalled(destination) => {
                    (destination, true, false)
                }
                crate::skills::SkillInstallOutcome::NotInstalled(destination) => {
                    bail!(
                        "project skill is not installed; run without --update: {}",
                        destination.display()
                    )
                }
                crate::skills::SkillInstallOutcome::SourceInProject => {
                    bail!("skill source is inside the project")
                }
            },
            None => {
                let root = if harness == "claude" {
                    crate::paths::claude_global_settings_dir().join("skills")
                } else {
                    crate::paths::codex_global_home().join("skills")
                };
                match crate::skills::publish_skill(&source, &root)? {
                    crate::skills::SkillPublishOutcome::Published(destination) => {
                        (destination, false, false)
                    }
                    crate::skills::SkillPublishOutcome::AlreadyPublished(destination) => {
                        (destination, true, false)
                    }
                }
            }
        };
        Ok(InstallOutcome {
            path,
            already,
            updated,
            version: skill.version.clone(),
        })
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn download_archive(url: &str) -> Result<Vec<u8>> {
    use futures::StreamExt;
    let parsed = validate_url(url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the skill archive runtime")?;
    runtime.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(ARCHIVE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the skill archive client")?;
        let response = client
            .get(parsed)
            .send()
            .await
            .context("cannot reach the skill archive")?;
        if !response.status().is_success() {
            bail!("skill archive returned {}", response.status());
        }
        if let Some(length) = response.content_length() {
            if length > MAX_ARCHIVE_BYTES as u64 {
                bail!("skill archive is larger than {MAX_ARCHIVE_BYTES} bytes");
            }
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("cannot read the skill archive")?;
            if bytes.len().saturating_add(chunk.len()) > MAX_ARCHIVE_BYTES {
                bail!("skill archive is larger than {MAX_ARCHIVE_BYTES} bytes");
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

fn extract_tar_gz(bytes: &[u8], destination: &Path) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let staging_root = destination
        .canonicalize()
        .context("canonicalize the skill staging directory")?;
    let mut entries = 0usize;
    let mut extracted = 0u64;
    for entry in archive.entries().context("read the skill archive")? {
        let mut entry = entry.context("read a skill archive entry")?;
        entries += 1;
        if entries > MAX_ARCHIVE_ENTRIES {
            bail!("skill archive has more than {MAX_ARCHIVE_ENTRIES} entries");
        }
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            bail!("skill archive contains a non-file entry");
        }
        let raw = entry.path().context("read a skill archive path")?;
        let relative = safe_archive_path(&raw)
            .with_context(|| format!("skill archive path {:?} is unsafe", raw))?;
        let target = staging_root.join(&relative);
        if !target.starts_with(&staging_root) {
            bail!("skill archive path {:?} escapes the staging directory", raw);
        }
        extracted = extracted
            .checked_add(entry.size())
            .context("skill archive size overflow")?;
        if extracted > MAX_EXTRACTED_BYTES {
            bail!("skill archive expands beyond {MAX_EXTRACTED_BYTES} bytes");
        }
        if kind.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if target
            .parent()
            .is_some_and(|parent| !parent.starts_with(&staging_root))
        {
            bail!("skill archive file escapes the staging directory");
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry
            .unpack(&target)
            .with_context(|| format!("extract skill file {relative:?}"))?;
    }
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

fn find_skill_root(unpack: &Path) -> Result<PathBuf> {
    if unpack.join("SKILL.md").is_file() || unpack.join("skill.md").is_file() {
        return Ok(unpack.to_path_buf());
    }
    let mut roots = Vec::new();
    for entry in std::fs::read_dir(unpack)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() && (path.join("SKILL.md").is_file() || path.join("skill.md").is_file()) {
            roots.push(path);
        }
    }
    match roots.len() {
        1 => Ok(roots.remove(0)),
        0 => bail!("skill archive has no SKILL.md"),
        _ => bail!("skill archive has more than one skill directory"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, body) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, path, body.as_bytes())
                .unwrap();
        }
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &tar).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn parses_and_ranks_skills() {
        let index = parse(
            br#"{"skills":[
                {"name":"deploy","version":"1.0.0","description":"Ship it","archive":"https://example.test/deploy.tgz","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                {"name":"deploy-aws","version":"2.0.0","archive":"https://example.test/aws.tgz","sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                {"name":"bad name","version":"1.0.0","archive":"http://example.test/x.tgz","sha256":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(index.skills.len(), 2);
        let found = search(&index, "deploy");
        assert_eq!(found[0].name, "deploy");
        assert_eq!(found[1].name, "deploy-aws");
    }

    #[test]
    fn extracts_only_safe_paths_and_finds_the_skill_root() {
        let root = tempfile::tempdir().unwrap();
        extract_tar_gz(&archive(&[("deploy/SKILL.md", "# Deploy")]), root.path()).unwrap();
        let skill = find_skill_root(root.path()).unwrap();
        assert!(skill.ends_with("deploy"));
        assert!(safe_archive_path(Path::new("../escape")).is_err());
        let empty = tempfile::tempdir().unwrap();
        extract_tar_gz(&archive(&[("empty.txt", "x")]), empty.path()).unwrap();
        assert!(find_skill_root(empty.path()).is_err());
    }
}
