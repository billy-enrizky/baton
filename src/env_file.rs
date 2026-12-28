//! A local `KEY=VALUE` secret file used after the environment variable.
//!
//! The file is optional. A configured file that exists but is unsafe or
//! unreadable is an error so `baton secret check` can name it instead of
//! silently falling back. Values are never included in an error.

use anyhow::{bail, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

/// A secret file is small. Anything larger is refused instead of loaded.
pub const MAX_ENV_FILE_BYTES: u64 = 64 * 1024;

/// The fallback secret file inside Baton home when `config.json` names none.
pub const DEFAULT_ENV_FILE: &str = "~/secrets.env";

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
    Ok(read_text(path)?.and_then(|text| parse(&text, key)))
}

/// Writes one key, preserving comments and unrelated lines and removing
/// duplicate matching lines. The write is atomic and the file stays owner-only
/// where the platform has permission bits.
pub fn write_key(path: &Path, key: &str, value: &str) -> Result<()> {
    validate_key(key)?;
    validate_value(value)?;
    let existing = read_text(path)?;
    let rendered = render_with_key(existing.as_deref(), key, value)?;
    if rendered.len() as u64 > MAX_ENV_FILE_BYTES {
        bail!(
            "{} would be larger than {} bytes",
            path.display(),
            MAX_ENV_FILE_BYTES
        );
    }
    if parse(&rendered, key).as_deref() != Some(value) {
        bail!("{} cannot store the value safely", path.display());
    }
    atomic_write_private(path, &rendered)
}

/// Removes every line for one key. Returns whether a line was removed.
pub fn remove_key(path: &Path, key: &str) -> Result<bool> {
    validate_key(key)?;
    let Some(existing) = read_text(path)? else {
        return Ok(false);
    };
    let (rendered, removed) = render_without_key(&existing, key);
    if !removed {
        return Ok(false);
    }
    atomic_write_private(path, &rendered)?;
    Ok(true)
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

fn validate_key(key: &str) -> Result<()> {
    let mut characters = key.chars();
    let Some(first) = characters.next() else {
        bail!("the secret name must not be empty");
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        bail!("the secret name must use ASCII letters, digits, and underscores and start with a letter or underscore");
    }
    Ok(())
}

fn validate_value(value: &str) -> Result<()> {
    if value.is_empty() {
        bail!("the secret value must not be empty");
    }
    if value
        .chars()
        .any(|character| matches!(character, '\r' | '\n' | '\0'))
    {
        bail!("the secret value must be one line");
    }
    Ok(())
}

fn read_text(path: &Path) -> Result<Option<String>> {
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
    Ok(Some(text))
}

fn strip_quotes(value: &str) -> &str {
    for quote in ['\'', '"'] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn line_key(line: &str) -> Option<&str> {
    let line = line
        .trim_end_matches('\n')
        .trim_end_matches('\r')
        .trim_start();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (name, _) = line.split_once('=')?;
    Some(name.trim())
}

fn rendered_assignment(key: &str, value: &str) -> Result<String> {
    let bare = format!("{key}={value}");
    if parse(&bare, key).as_deref() == Some(value) {
        return Ok(bare);
    }
    for quote in ['"', '\''] {
        let quoted = format!("{key}={quote}{value}{quote}");
        if parse(&quoted, key).as_deref() == Some(value) {
            return Ok(quoted);
        }
    }
    bail!("the secret value cannot be represented in an env file")
}

fn render_with_key(existing: Option<&str>, key: &str, value: &str) -> Result<String> {
    let assignment = rendered_assignment(key, value)?;
    let mut rendered = String::new();
    if let Some(existing) = existing {
        for line in existing.split_inclusive('\n') {
            if line_key(line) == Some(key) {
                continue;
            }
            rendered.push_str(line);
        }
        if !rendered.is_empty() && !rendered.ends_with('\n') {
            rendered.push('\n');
        }
    }
    rendered.push_str(&assignment);
    rendered.push('\n');
    Ok(rendered)
}

fn render_without_key(existing: &str, key: &str) -> (String, bool) {
    let mut rendered = String::new();
    let mut removed = false;
    for line in existing.split_inclusive('\n') {
        if line_key(line) == Some(key) {
            removed = true;
            continue;
        }
        rendered.push_str(line);
    }
    (rendered, removed)
}

fn atomic_write_private(path: &Path, text: &str) -> Result<()> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        bail!("{} must name a directory", path.display());
    };
    crate::claim::create_private_dir(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("secrets.env");
    let temp = parent.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options
            .open(&temp)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        handle
            .write_all(text.as_bytes())
            .with_context(|| format!("cannot write {}", temp.display()))?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&temp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        #[cfg(unix)]
        {
            let _ = std::fs::File::open(parent).and_then(|directory| directory.sync_all());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn private_file(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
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
        assert!(!remove_key(&dir.path().join("absent"), "KEY").unwrap());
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
        assert_eq!(DEFAULT_ENV_FILE, "~/secrets.env");
    }

    #[test]
    fn an_owner_only_file_supplies_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = private_file(dir.path(), "env", "KEY=secret\n");
        assert_eq!(read_key(&path, "KEY").unwrap().as_deref(), Some("secret"));
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_refused_and_never_reads_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = private_file(dir.path(), "target", "KEY=secret\n");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let read_error = read_key(&link, "KEY").unwrap_err();
        assert!(read_error.to_string().contains("symlink"), "{read_error}");
        let write_error = write_key(&link, "KEY", "new").unwrap_err();
        assert!(write_error.to_string().contains("symlink"), "{write_error}");
        assert_eq!(read_key(&target, "KEY").unwrap().as_deref(), Some("secret"));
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

    #[test]
    fn write_preserves_comments_and_other_keys_and_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let path = private_file(
            dir.path(),
            "env",
            "# keep this\nOTHER=one\nKEY=old\n# middle\nKEY=older",
        );
        write_key(&path, "KEY", "new value").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep this\n"), "{text}");
        assert!(text.contains("# middle\n"), "{text}");
        assert!(text.contains("OTHER=one\n"), "{text}");
        assert_eq!(text.matches("KEY=").count(), 1, "{text}");
        assert_eq!(parse(&text, "KEY").as_deref(), Some("new value"));
        assert_eq!(
            read_key(&path, "KEY").unwrap().as_deref(),
            Some("new value")
        );
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn write_creates_a_private_file_and_parent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("secrets.env");
        write_key(&path, "BATON_KEY_CODEX_WORK", "sk-test").unwrap();
        assert_eq!(
            read_key(&path, "BATON_KEY_CODEX_WORK").unwrap().as_deref(),
            Some("sk-test")
        );
        #[cfg(unix)]
        {
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn write_round_trips_values_that_look_like_quotes_or_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = private_file(dir.path(), "env", "");
        for value in [
            "plain",
            "\"quoted\"",
            "'quoted'",
            " padded ",
            "a=b#c",
            "   ",
        ] {
            write_key(&path, "KEY", value).unwrap();
            assert_eq!(
                read_key(&path, "KEY").unwrap().as_deref(),
                Some(value),
                "value {value:?}"
            );
        }
    }

    #[test]
    fn write_rejects_bad_names_and_multiline_or_empty_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("env");
        for key in ["", "1KEY", "BAD-NAME", "BAD NAME", "KEY\nX"] {
            assert!(write_key(&path, key, "value").is_err(), "{key:?}");
        }
        for value in ["", "one\ntwo", "one\rtwo", "one\0two"] {
            assert!(write_key(&path, "KEY", value).is_err(), "{value:?}");
        }
        assert!(!path.exists());
    }

    #[test]
    fn remove_key_keeps_other_lines_and_reports_whether_it_removed_any() {
        let dir = tempfile::tempdir().unwrap();
        let path = private_file(
            dir.path(),
            "env",
            "# comment\nKEY=one\nOTHER=two\nKEY=three\n",
        );
        assert!(remove_key(&path, "KEY").unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# comment\nOTHER=two\n");
        assert!(!remove_key(&path, "KEY").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}
