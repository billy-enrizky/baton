//! The helper update feed. The feed is a small JSON manifest with one archive
//! for the current target. Baton verifies the SHA-256 and the new binary's
//! `--version` before replacing the installed executable. An administrator can
//! point the managed policy at another feed or turn updates off.

use anyhow::{bail, Context, Result};
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::time::Duration;

/// The public release feed used when a managed policy does not name another
/// one. GitHub serves the manifest from the newest release.
pub const DEFAULT_FEED_URL: &str =
    "https://github.com/billy-enrizky/baton/releases/latest/download/update-manifest.json";
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_REDIRECTS: usize = 6;
const FEED_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManifestFile {
    #[serde(default)]
    schema_version: Option<u32>,
    version: String,
    assets: BTreeMap<String, AssetFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetFile {
    url: String,
    sha256: String,
}

/// A target key matches the archive name Baton publishes, for example
/// `aarch64-apple-darwin`. Unix archives are tar.gz and the Windows archive is
/// a zip holding `baton.exe`.
pub fn target_triple() -> Option<&'static str> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Some("aarch64-apple-darwin")
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Some("x86_64-apple-darwin")
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some("aarch64-unknown-linux-gnu")
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some("x86_64-unknown-linux-gnu")
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some("x86_64-pc-windows-msvc")
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    {
        None
    }
}

/// Feed and asset URLs must be HTTPS. Loopback HTTP is allowed for a local
/// test feed.
pub fn validate_feed_url(value: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(value).context("update feed URL is invalid")?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http"
            if matches!(
                parsed.host_str(),
                Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
            ) =>
        {
            Ok(parsed)
        }
        _ => bail!("update feed URL must use https (http is allowed only for localhost)"),
    }
}

/// The result of checking the feed without replacing the executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedCheck {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub feed_url: String,
}

/// Parses a manifest and resolves the selected asset URL against the feed URL.
pub fn parse_manifest(bytes: &[u8], target: &str, base: &reqwest::Url) -> Result<Manifest> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        bail!("update manifest is larger than {MAX_MANIFEST_BYTES} bytes");
    }
    let file: ManifestFile =
        serde_json::from_slice(bytes).context("invalid update manifest JSON")?;
    if let Some(version) = file.schema_version {
        if version != 1 {
            bail!("unsupported update manifest schemaVersion {version}; this Baton reads 1");
        }
    }
    let version = file.version.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    if version.is_empty()
        || version.len() > 64
        || !version.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+')
        })
    {
        bail!("update manifest version is invalid");
    }
    let asset = file
        .assets
        .get(target)
        .with_context(|| format!("update manifest has no asset for {target}"))?;
    let url = base
        .join(asset.url.trim())
        .context("update asset URL is invalid")?;
    let url = validate_feed_url(url.as_str())?;
    let sha256 = asset.sha256.trim().to_ascii_lowercase();
    if sha256.len() != 64
        || !sha256
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    {
        bail!("update asset sha256 is invalid");
    }
    Ok(Manifest {
        version: version.to_string(),
        url: url.to_string(),
        sha256,
    })
}

/// Downloads a bounded response, following only validated HTTPS or loopback
/// redirects.
fn download(url: &str, max_bytes: usize) -> Result<Vec<u8>> {
    use futures::StreamExt;
    let parsed = validate_feed_url(url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the update runtime")?;
    runtime.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(FEED_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("cannot create the update client")?;
        let mut current = parsed;
        let mut seen = BTreeSet::new();
        seen.insert(current.as_str().to_string());
        let response = loop {
            if seen.len() > MAX_REDIRECTS {
                bail!("update feed redirected too many times");
            }
            let response = client
                .get(current.clone())
                .send()
                .await
                .map_err(|error| anyhow::anyhow!("cannot reach the update feed: {error:#}"))?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .context("update feed redirect has no Location header")?;
                let next = current
                    .join(location)
                    .context("update feed redirect has an invalid URL")?;
                validate_feed_url(next.as_str())?;
                if !seen.insert(next.as_str().to_string()) {
                    bail!("update feed redirect loop");
                }
                current = next;
                continue;
            }
            if !response.status().is_success() {
                bail!("update feed returned {}", response.status());
            }
            break response;
        };
        if let Some(length) = response.content_length() {
            if length > max_bytes as u64 {
                bail!("update response is larger than {max_bytes} bytes");
            }
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("cannot read the update response")?;
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                bail!("update response is larger than {max_bytes} bytes");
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

fn verify_sha(bytes: &[u8], expected: &str) -> Result<()> {
    let actual = sha256_hex(bytes);
    if actual != expected {
        bail!("update archive checksum mismatch");
    }
    Ok(())
}

/// Reads a tar.gz containing exactly one regular `baton` file.
fn extract_baton(archive: &[u8]) -> Result<Vec<u8>> {
    let decoder = GzDecoder::new(Cursor::new(archive));
    let mut archive = tar::Archive::new(decoder);
    let mut binary = None;
    let mut extracted = 0u64;
    for entry in archive.entries().context("read the update archive")? {
        let mut entry = entry.context("read an update archive entry")?;
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() {
            bail!("update archive contains a non-file entry");
        }
        let path = entry.path().context("read an update archive path")?;
        let text = path.to_string_lossy();
        if text != "baton" && text != "./baton" {
            bail!("update archive contains unexpected entry {text:?}");
        }
        if binary.is_some() {
            bail!("update archive contains more than one baton entry");
        }
        extracted = extracted
            .checked_add(entry.size())
            .context("update archive size overflow")?;
        if extracted > MAX_EXTRACTED_BYTES {
            bail!("update archive expands beyond {MAX_EXTRACTED_BYTES} bytes");
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut bytes)
            .context("read the update binary")?;
        binary = Some(bytes);
    }
    binary.context("update archive does not contain baton")
}

/// Reads a zip containing exactly one regular `baton.exe` file.
fn extract_baton_zip(archive: &[u8]) -> Result<Vec<u8>> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(archive)).context("read the update zip archive")?;
    let mut binary = None;
    let mut extracted = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .context("read an update zip entry")?;
        if !entry.is_file() {
            bail!("update archive contains a non-file entry");
        }
        let name = entry
            .name()
            .context("read an update zip path")?
            .to_string();
        if name != "baton.exe" && name != "./baton.exe" {
            bail!("update archive contains unexpected entry {name:?}");
        }
        if binary.is_some() {
            bail!("update archive contains more than one baton entry");
        }
        let size = entry.size();
        extracted = extracted
            .checked_add(size)
            .context("update archive size overflow")?;
        if extracted > MAX_EXTRACTED_BYTES {
            bail!("update archive expands beyond {MAX_EXTRACTED_BYTES} bytes");
        }
        let mut bytes = Vec::with_capacity(size as usize);
        entry
            .read_to_end(&mut bytes)
            .context("read the update binary")?;
        if bytes.len() as u64 != size {
            bail!("update archive entry size does not match its header");
        }
        binary = Some(bytes);
    }
    binary.context("update archive does not contain baton.exe")
}

/// Windows releases ship a zip; every other target ships a tar.gz.
fn extract_for_target(archive: &[u8], target: &str) -> Result<Vec<u8>> {
    if target.contains("windows") {
        extract_baton_zip(archive)
    } else {
        extract_baton(archive)
    }
}

#[cfg(unix)]
fn replace_executable(exe: &Path, bytes: &[u8], version: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let exe = exe
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", exe.display()))?;
    if !exe.is_file() {
        bail!("update target is not a regular file: {}", exe.display());
    }
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .context("update target has no file name")?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let temp = exe.with_file_name(format!(".{name}.update-{}-{stamp}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .with_context(|| format!("cannot create {}", temp.display()))?;
    let result = (|| -> Result<()> {
        file.write_all(bytes)
            .context("cannot write the update binary")?;
        file.sync_all().context("cannot sync the update binary")?;
        drop(file);
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755))
            .context("cannot make the update binary executable")?;
        let mut command = std::process::Command::new(&temp);
        command
            .arg("--version")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // Another test's fork can inherit the just-written file's handle until
        // it execs. The shared test-only spawn retries that transient ETXTBSY;
        // a production spawn gets one attempt.
        let output = crate::git_workflow::spawn_child(&mut command, "the update binary")?
            .wait_with_output()
            .context("cannot run the update binary")?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() || !text.contains(&format!("baton {version}")) {
            bail!("update binary did not report version {version}");
        }
        std::fs::rename(&temp, &exe)
            .with_context(|| format!("cannot replace {}", exe.display()))?;
        if let Some(parent) = exe.parent() {
            let _ = std::fs::File::open(parent).and_then(|dir| dir.sync_all());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(windows)]
fn cleanup_stale_updates(exe: &Path, name: &str) {
    let Some(parent) = exe.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let old_prefix = format!(".{name}.old-");
    let update_prefix = format!(".{name}.update-");
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(text) = file_name.to_str() else {
            continue;
        };
        if text.starts_with(&old_prefix) || text.starts_with(&update_prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(windows)]
fn replace_executable(exe: &Path, bytes: &[u8], version: &str) -> Result<()> {
    let exe = exe
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", exe.display()))?;
    if !exe.is_file() {
        bail!("update target is not a regular file: {}", exe.display());
    }
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .context("update target has no file name")?;
    cleanup_stale_updates(&exe, name);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let temp = exe.with_file_name(format!(".{name}.update-{}-{stamp}", std::process::id()));
    let backup = exe.with_file_name(format!(".{name}.old-{}-{stamp}", std::process::id()));
    let result = (|| -> Result<()> {
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .with_context(|| format!("cannot create {}", temp.display()))?;
            file.write_all(bytes)
                .context("cannot write the update binary")?;
            file.sync_all().context("cannot sync the update binary")?;
        }
        let mut command = std::process::Command::new(&temp);
        command
            .arg("--version")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = crate::git_workflow::spawn_child(&mut command, "the update binary")?
            .wait_with_output()
            .context("cannot run the update binary")?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() || !text.contains(&format!("baton {version}")) {
            bail!("update binary did not report version {version}");
        }
        // Windows lets a running executable be renamed, but not overwritten.
        // Move the running image aside, put the verified binary in its place,
        // and remove the old image after it exits on a later run if it is
        // still locked.
        std::fs::rename(&exe, &backup)
            .with_context(|| format!("cannot move the running executable at {}", exe.display()))?;
        if let Err(error) = std::fs::rename(&temp, &exe) {
            let _ = std::fs::rename(&backup, &exe);
            return Err(error).with_context(|| format!("cannot replace {}", exe.display()));
        }
        let _ = std::fs::remove_file(&backup);
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(not(any(unix, windows)))]
fn replace_executable(_exe: &Path, _bytes: &[u8], _version: &str) -> Result<()> {
    bail!("custom-feed self-update is not supported on this platform; use the installer")
}

fn numeric_version(value: &str) -> Option<(u64, u64, u64)> {
    let core = value.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

fn version_is_older(candidate: &str, current: &str) -> bool {
    match (numeric_version(candidate), numeric_version(current)) {
        (Some(candidate), Some(current)) => candidate < current,
        _ => false,
    }
}

fn managed_path_block_reason(exe: &Path) -> Option<String> {
    let text = exe.to_string_lossy().replace('\\', "/");
    const MANAGED: [&str; 4] = [
        "/opt/homebrew/",
        "/usr/local/Cellar/",
        "/usr/local/Homebrew/",
        "/home/linuxbrew/.linuxbrew/",
    ];
    if MANAGED.iter().any(|prefix| text.starts_with(prefix)) {
        return Some("Homebrew manages this install.".to_string());
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let writable = |path: &Path| {
            CString::new(path.as_os_str().as_bytes())
                .ok()
                .is_some_and(|value| unsafe { libc::access(value.as_ptr(), libc::W_OK) == 0 })
        };
        let parent = exe.parent().unwrap_or_else(|| Path::new("/"));
        if !writable(exe) || !writable(parent) {
            return Some("Your package manager manages this install.".to_string());
        }
    }
    #[cfg(windows)]
    {
        if text.to_ascii_lowercase().contains("/program files") {
            return Some("This install needs an administrator to update.".to_string());
        }
    }
    None
}

/// Why a running helper cannot replace itself in place. Installed helpers
/// update from the release feed; a development build, a Homebrew install, or a
/// system package must be updated by its owner.
pub fn update_block_reason(exe: &Path) -> Option<String> {
    if cfg!(debug_assertions) {
        return Some("This copy of Baton runs from a source build and is not updated here.".to_string());
    }
    if std::env::var_os("BATON_DISABLE_AUTO_UPDATE").is_some() {
        return Some("Automatic updates are turned off on this computer.".to_string());
    }
    managed_path_block_reason(exe)
}

fn resolve_feed(feed_url: &str) -> Result<(FeedCheck, Manifest)> {
    let target =
        target_triple().context("custom-feed self-update is not supported for this target")?;
    let feed = validate_feed_url(feed_url)?;
    let manifest_bytes = download(feed.as_str(), MAX_MANIFEST_BYTES)?;
    let manifest = parse_manifest(&manifest_bytes, target, &feed)?;
    let current = env!("CARGO_PKG_VERSION");
    let available = manifest.version != current && !version_is_older(&manifest.version, current);
    Ok((
        FeedCheck {
            current: current.to_string(),
            latest: manifest.version.clone(),
            available,
            feed_url: feed.to_string(),
        },
        manifest,
    ))
}

/// Reads the feed manifest and reports whether a newer version is published
/// without downloading or replacing the executable.
pub fn check_feed(feed_url: &str) -> Result<FeedCheck> {
    resolve_feed(feed_url).map(|(check, _)| check)
}

/// Fetches the manifest, verifies the archive, and replaces the running
/// executable. A manifest naming the running version makes no change, and a
/// manifest naming an older version is refused.
pub fn update_from_feed(feed_url: &str, exe: &Path) -> Result<String> {
    let (check, manifest) = resolve_feed(feed_url)?;
    if manifest.version == check.current {
        return Ok(format!("already up to date at {}", manifest.version));
    }
    if version_is_older(&manifest.version, &check.current) {
        bail!(
            "update feed offers older version {}; running {}",
            manifest.version,
            check.current
        );
    }
    let target =
        target_triple().context("custom-feed self-update is not supported for this target")?;
    let archive = download(&manifest.url, MAX_ARCHIVE_BYTES)?;
    verify_sha(&archive, &manifest.sha256)?;
    let binary = extract_for_target(&archive, target)?;
    replace_executable(exe, &binary, &manifest.version)?;
    Ok(format!("updated to {}", manifest.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn manifest(url: &str) -> Vec<u8> {
        format!(
            r#"{{"schemaVersion":1,"version":"v9.9.9","assets":{{"test-target":{{"url":"{url}","sha256":"{SHA}"}}}}}}"#
        )
        .into_bytes()
    }

    fn base() -> reqwest::Url {
        reqwest::Url::parse("https://updates.example.com/feed/manifest.json").unwrap()
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn manifest_selects_the_target_and_resolves_a_relative_asset() {
        let parsed = parse_manifest(
            &manifest("baton-test-target.tar.gz"),
            "test-target",
            &base(),
        )
        .unwrap();
        assert_eq!(parsed.version, "9.9.9");
        assert_eq!(
            parsed.url,
            "https://updates.example.com/feed/baton-test-target.tar.gz"
        );
        assert_eq!(parsed.sha256, SHA);
        assert!(
            parse_manifest(&manifest("baton.tar.gz"), "other-target", &base())
                .unwrap_err()
                .to_string()
                .contains("no asset")
        );
        assert!(parse_manifest(
            br#"{"schemaVersion":2,"version":"9.9.9","assets":{}}"#,
            "test-target",
            &base()
        )
        .unwrap_err()
        .to_string()
        .contains("schemaVersion 2"));
        assert!(parse_manifest(
            br#"{"schemaVersion":1,"version":"9.9.9","assets":{"test-target":{"url":"https://x/a.tgz","sha256":"bad"}}}"#,
            "test-target",
            &base()
        )
        .unwrap_err()
        .to_string()
        .contains("sha256"));
        assert!(parse_manifest(
            br#"{"schemaVersion":1,"version":"9.9.9","assets":{"test-target":{"url":"http://updates.example.com/a.tgz","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}}"#,
            "test-target",
            &base()
        )
        .unwrap_err()
        .to_string()
        .contains("https"));
    }

    #[test]
    fn extract_accepts_one_binary_and_refuses_other_entries() {
        let archive = tar_gz(&[("baton", b"binary")]);
        assert_eq!(extract_baton(&archive).unwrap(), b"binary");
        let other = tar_gz(&[("other", b"binary")]);
        assert!(extract_baton(&other)
            .unwrap_err()
            .to_string()
            .contains("unexpected entry"));
        let empty = tar_gz(&[]);
        assert!(extract_baton(&empty)
            .unwrap_err()
            .to_string()
            .contains("does not contain baton"));
    }

    #[test]
    fn an_older_feed_version_is_refused() {
        assert!(version_is_older("0.4.78", "0.4.79"));
        assert!(!version_is_older("0.4.79", "0.4.79"));
        assert!(!version_is_older("0.4.80", "0.4.79"));
        assert!(!version_is_older("custom", "0.4.79"));
    }

    #[test]
    fn verify_sha_accepts_only_the_exact_digest() {
        let bytes = b"baton archive";
        assert!(verify_sha(bytes, &sha256_hex(bytes)).is_ok());
        assert!(verify_sha(bytes, SHA).is_err());
    }

    fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for (name, data) in entries {
                writer
                    .start_file(*name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn extract_zip_accepts_one_windows_binary_and_refuses_other_entries() {
        let archive = zip_archive(&[("baton.exe", b"binary")]);
        assert_eq!(extract_baton_zip(&archive).unwrap(), b"binary");
        assert_eq!(
            extract_for_target(&archive, "x86_64-pc-windows-msvc").unwrap(),
            b"binary"
        );
        let other = zip_archive(&[("other.exe", b"binary")]);
        assert!(extract_baton_zip(&other)
            .unwrap_err()
            .to_string()
            .contains("unexpected entry"));
        let empty = zip_archive(&[]);
        assert!(extract_baton_zip(&empty)
            .unwrap_err()
            .to_string()
            .contains("does not contain baton.exe"));
    }

    #[test]
    fn unix_targets_use_the_tar_extractor() {
        let archive = tar_gz(&[("baton", b"binary")]);
        assert_eq!(
            extract_for_target(&archive, "aarch64-apple-darwin").unwrap(),
            b"binary"
        );
        assert!(extract_for_target(&archive, "x86_64-pc-windows-msvc").is_err());
    }

    #[test]
    fn managed_paths_refuse_self_replacement() {
        assert!(managed_path_block_reason(Path::new("/opt/homebrew/bin/baton"))
            .unwrap()
            .contains("Homebrew"));
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("baton");
        std::fs::write(&exe, b"baton").unwrap();
        assert!(managed_path_block_reason(&exe).is_none());
    }

    #[test]
    fn debug_builds_never_replace_themselves() {
        assert!(update_block_reason(Path::new("/tmp/baton"))
            .unwrap()
            .contains("source build"));
    }

    #[cfg(unix)]
    #[test]
    fn replace_executable_checks_the_version_before_replacing() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("baton");
        std::fs::write(&exe, "#!/bin/sh\necho 'baton 1.0.0'\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

        let wrong = b"#!/bin/sh\necho 'baton 1.0.0'\n";
        assert!(replace_executable(&exe, wrong, "2.0.0").is_err());
        assert!(std::fs::read_to_string(&exe).unwrap().contains("1.0.0"));

        let next = b"#!/bin/sh\necho 'baton 2.0.0'\n";
        replace_executable(&exe, next, "2.0.0").unwrap();
        assert!(std::fs::read_to_string(&exe).unwrap().contains("2.0.0"));
        assert_ne!(
            std::fs::metadata(&exe).unwrap().permissions().mode() & 0o111,
            0
        );
    }
}
