//! A local `KEY=VALUE` secret file used after the environment variable.
//!
//! The file is optional. A configured file that exists but is unsafe or
//! unreadable is an error so `baton secret check` can name it instead of
//! silently falling back. Values are never included in an error.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// A secret file is small. Anything larger is refused instead of loaded.
pub const MAX_ENV_FILE_BYTES: u64 = 64 * 1024;

/// Expands a configured path and reads one key. `~/` is the only expansion;
/// every other relative path is refused.
pub fn resolve(home: &Path, configured: &str, key: &str) -> Result<Option<String>> {
    let path = expand(home, configured)?;
    read_key(&path, key)
}

pub fn expand(home: &Path, configured: &str) -> Result<PathBuf> {
    let configured = configured.trim();
    if configured.is_empty() {
        bail!("envFile is empty");
    }
    if let Some(rest) = configured.strip_prefix("~/") {
        return Ok(home.join(rest));
    }
    let path = PathBuf::from(configured);
    if !path.is_absolute() {
        bail!("envFile must be an absolute path or start with ~/");
    }
    Ok(path)
}

pub fn read_key(path: &Path, key: &str) -> Result<Option<String>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        bail!("{} is a symlink; use the real file", path.display());
    }
    if !metadata.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    if metadata.len() > MAX_ENV_FILE_BYTES {
        bail!(
            "{} is larger than {} bytes",
            path.display(),
            MAX_ENV_FILE_BYTES
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!(
                "{} is readable by other users; run chmod 600 {}",
                path.display(),
                path.display()
            );
        }
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(parse(&text, key))
}

/// Parses `KEY=VALUE` lines. Blank lines and `#` comments are ignored, a
/// matching pair of quotes is removed, and the last duplicate wins. There is
/// no interpolation and no shell evaluation.
pub fn parse(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r').trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let value = value.trim();
        let value = strip_quotes(value);
        found = Some(value.to_string());
    }
    found.filter(|value| !value.is_empty())
}

fn strip_quotes(value: &str) -> &str {
    for quote in ['\'', '"'] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return &value[1..value.len() - 1];
        }
    }
    value
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn private_file(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    #[test]
    fn parse_reads_comments_crlf_quotes_and_the_last_duplicate() {
        let text = "# comment\r\n\r\nOTHER=1\r\nKEY = first\r\nKEY=\"second value\"\r\n";
        assert_eq!(parse(text, "KEY").as_deref(), Some("second value"));
        assert_eq!(parse(text, "OTHER").as_deref(), Some("1"));
        assert_eq!(parse(text, "MISSING"), None);
        assert_eq!(parse("KEY='quoted'", "KEY").as_deref(), Some("quoted"));
        assert_eq!(parse("KEY=\"half", "KEY").as_deref(), Some("\"half"));
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_key(&dir.path().join("absent"), "KEY").unwrap(), None);
    }

    #[test]
    fn a_relative_path_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let error = resolve(home.path(), "env", "KEY").unwrap_err();
        assert!(error.to_string().contains("absolute"), "{error}");
        assert_eq!(
            expand(home.path(), "~/secrets.env").unwrap(),
            home.path().join("secrets.env")
        );
    }

    #[test]
    fn an_owner_only_file_supplies_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = private_file(dir.path(), "env", "KEY=secret\n");
        assert_eq!(read_key(&path, "KEY").unwrap().as_deref(), Some("secret"));
    }

    #[test]
    fn a_file_readable_by_others_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("env");
        std::fs::write(&path, "KEY=secret\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = read_key(&path, "KEY").unwrap_err();
        assert!(
            error.to_string().contains("readable by other users"),
            "{error}"
        );
        assert!(!format!("{error:?}").contains("secret"));
    }

    #[test]
    fn a_symlink_is_refused_and_never_reads_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = private_file(dir.path(), "target", "KEY=secret\n");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = read_key(&link, "KEY").unwrap_err();
        assert!(error.to_string().contains("symlink"), "{error}");
    }

    #[test]
    fn an_oversized_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = private_file(dir.path(), "env", "");
        let handle = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        handle.set_len(MAX_ENV_FILE_BYTES + 1).unwrap();
        let error = read_key(&path, "KEY").unwrap_err();
        assert!(error.to_string().contains("larger than"), "{error}");
    }
}
