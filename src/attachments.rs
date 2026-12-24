//! Image attachments that travel with a prompt as absolute local paths.
//!
//! The composer cannot pass a second field through every provider boundary, so
//! it appends one marker line per image. The Codex adapter removes the markers
//! and sends `localImage` items. Claude sends base64 image blocks. Other
//! providers refuse the marker before a turn starts.

use anyhow::{bail, Context, Result};
use base64::Engine;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const MARKER_PREFIX: &str = "[image: ";
pub const FILE_MARKER_PREFIX: &str = "[file: ";
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(extension))
        })
}

pub fn validate_image_path(path: &Path) -> Result<()> {
    let metadata =
        std::fs::metadata(path).with_context(|| format!("cannot read image {}", path.display()))?;
    if !metadata.is_file() {
        bail!("image path is not a file: {}", path.display());
    }
    if !is_image_path(path) {
        bail!(
            "unsupported image type for {}; use png, jpg, jpeg, gif, or webp",
            path.display()
        );
    }
    if metadata.len() == 0 {
        bail!("image is empty: {}", path.display());
    }
    if metadata.len() > MAX_IMAGE_BYTES {
        bail!(
            "image is larger than 20 MiB: {} ({} bytes)",
            path.display(),
            metadata.len()
        );
    }
    Ok(())
}

pub fn validate_file_path(path: &Path) -> Result<()> {
    let metadata =
        std::fs::metadata(path).with_context(|| format!("cannot read file {}", path.display()))?;
    if !metadata.is_file() {
        bail!("file path is not a file: {}", path.display());
    }
    if metadata.len() == 0 {
        bail!("file is empty: {}", path.display());
    }
    if metadata.len() > MAX_FILE_BYTES {
        bail!(
            "file is larger than 20 MiB: {} ({} bytes)",
            path.display(),
            metadata.len()
        );
    }
    Ok(())
}

/// Reads one validated PDF for Claude's `document` content block. The media
/// type and standard base64 payload are returned separately.
pub fn read_document_base64(path: &Path) -> Result<(&'static str, String)> {
    validate_file_path(path)?;
    let media_type = file_media_type(path);
    if media_type != "application/pdf" {
        bail!("unsupported document type for {}", path.display());
    }
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok((
        media_type,
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

pub fn file_marker(path: &Path) -> String {
    format!("{FILE_MARKER_PREFIX}{}]", path.display())
}

/// A file marker that stays project-relative when the file is inside `cwd`.
/// The stored prompt and every handoff then avoid the home directory.
pub fn file_marker_for(cwd: &Path, path: &Path) -> String {
    let absolute = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let shown = absolute.strip_prefix(&root).unwrap_or(&absolute);
    format!("{FILE_MARKER_PREFIX}{}]", shown.display())
}

pub fn file_media_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "jsonl" => "application/x-ndjson",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "js" => "text/javascript",
        "ts" => "text/typescript",
        _ => "application/octet-stream",
    }
}

pub fn image_marker(path: &Path) -> String {
    format!("{MARKER_PREFIX}{}]", path.display())
}
pub fn image_media_type(path: &Path) -> Result<&'static str> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => Ok("image/png"),
        "jpg" | "jpeg" => Ok("image/jpeg"),
        "gif" => Ok("image/gif"),
        "webp" => Ok("image/webp"),
        _ => bail!("unsupported image type for {}", path.display()),
    }
}

/// Reads one validated image for a provider that carries image bytes inline.
/// The media type and standard base64 payload are returned separately because
/// Claude's stream-json input names them as sibling fields.
pub fn read_image_base64(path: &Path) -> Result<(&'static str, String)> {
    validate_image_path(path)?;
    let media_type = image_media_type(path)?;
    let bytes =
        std::fs::read(path).with_context(|| format!("cannot read image {}", path.display()))?;
    Ok((
        media_type,
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

/// The compact transcript label for one marker line, or `None` for ordinary
/// text. The full path stays in the stored prompt for the adapter.
/// The kind and file name of a full-line attachment marker.
pub fn attachment_marker(line: &str) -> Option<(&'static str, String)> {
    let image = line.strip_prefix(MARKER_PREFIX).map(|rest| ("image", rest));
    let file = line
        .strip_prefix(FILE_MARKER_PREFIX)
        .map(|rest| ("file", rest));
    let (kind, rest) = image.or(file)?;
    let path = rest.strip_suffix(']')?.trim();
    if path.is_empty() {
        return None;
    }
    Some((
        kind,
        Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(path)
            .to_string(),
    ))
}

/// The path of a full-line attachment marker, for rendering its preview.
pub fn marker_path(line: &str) -> Option<PathBuf> {
    for prefix in [MARKER_PREFIX, FILE_MARKER_PREFIX] {
        if let Some(rest) = line.strip_prefix(prefix) {
            if let Some(path) = rest.strip_suffix(']') {
                let path = path.trim();
                if !path.is_empty() {
                    return Some(PathBuf::from(path));
                }
            }
        }
    }
    None
}

pub fn marker_file_name(line: &str) -> Option<String> {
    attachment_marker(line).map(|(_, name)| name)
}

/// Splits one prompt into text without file-marker lines and the file paths in
/// marker order.
pub fn split_file_markers(prompt: &str) -> (String, Vec<PathBuf>) {
    let mut lines = Vec::new();
    let mut files = Vec::new();
    for line in prompt.lines() {
        if let Some(rest) = line.strip_prefix(FILE_MARKER_PREFIX) {
            if let Some(path) = rest.strip_suffix(']') {
                let path = path.trim();
                if !path.is_empty() {
                    files.push(PathBuf::from(path));
                    continue;
                }
            }
        }
        lines.push(line);
    }
    (lines.join("\n").trim_end().to_string(), files)
}

pub fn has_file_markers(prompt: &str) -> bool {
    prompt
        .lines()
        .any(|line| line.starts_with(FILE_MARKER_PREFIX) && line.ends_with(']'))
}

/// Splits one prompt into text without marker lines and the image paths in
/// marker order. A marker is a full line; ordinary prose that mentions
/// `[image: ...]` inline stays literal.
pub fn split_image_markers(prompt: &str) -> (String, Vec<PathBuf>) {
    let mut lines = Vec::new();
    let mut images = Vec::new();
    for line in prompt.lines() {
        if let Some(rest) = line.strip_prefix(MARKER_PREFIX) {
            if let Some(path) = rest.strip_suffix(']') {
                let path = path.trim();
                if !path.is_empty() {
                    images.push(PathBuf::from(path));
                    continue;
                }
            }
        }
        lines.push(line);
    }
    (lines.join("\n").trim_end().to_string(), images)
}

/// Where browser uploads land under the Baton home. The attachment marker
/// keeps the path, so an upload stays readable for any later turn.
pub const UPLOAD_DIR: &str = "attachments";
const UPLOAD_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const UPLOAD_MAX_NAME: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpload {
    pub path: PathBuf,
    pub name: String,
    pub kind: &'static str,
    pub bytes: usize,
}

/// A plain file name for a browser upload: no path separators, a non-empty
/// stem, a simple extension, and any other character turned into `-`.
pub fn upload_file_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > UPLOAD_MAX_NAME {
        bail!("attachment name must be 1 to {UPLOAD_MAX_NAME} characters");
    }
    if trimmed.contains(['/', '\\']) || trimmed.starts_with('.') {
        bail!("attachment name must be a plain file name");
    }
    let path = Path::new(trimmed);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .trim();
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem.is_empty() {
        bail!("attachment name needs a file name before its extension");
    }
    if extension.is_empty()
        || extension.len() > 12
        || !extension.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        bail!("attachment needs a simple file extension");
    }
    let safe_stem: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .take(80)
        .collect();
    Ok(format!("{safe_stem}.{extension}"))
}

/// Writes a browser upload under `<home>/attachments/upload-<id>-<name>`.
/// The bytes are decoded and size-checked before anything touches disk, and
/// old uploads are pruned by age; other files in the directory stay.
pub fn stage_upload(home: &Path, name: &str, data: &str) -> Result<StagedUpload> {
    let file_name = upload_file_name(name)?;
    let image = is_image_path(Path::new(&file_name));
    let max_encoded = (MAX_FILE_BYTES as usize).div_ceil(3) * 4 + 4;
    let payload = data.trim();
    if payload.len() > max_encoded {
        bail!("attachment is larger than 20 MiB");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .context("attachment data is not base64")?;
    if bytes.is_empty() {
        bail!("attachment is empty");
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!("attachment is larger than 20 MiB");
    }
    let dir = home.join(UPLOAD_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    prune_old_uploads(&dir);
    let id = uuid::Uuid::new_v4().simple();
    let target = dir.join(format!("upload-{id}-{file_name}"));
    std::fs::write(&target, &bytes)
        .with_context(|| format!("cannot write {}", target.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
    }
    Ok(StagedUpload {
        path: target,
        name: file_name,
        kind: if image { "image" } else { "file" },
        bytes: bytes.len(),
    })
}

fn prune_old_uploads(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("upload-") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > UPLOAD_RETENTION);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn markers_round_trip_and_stay_out_of_the_text() {
        let prompt = format!(
            "look at this\n{}\nand this\n{}\n",
            image_marker(Path::new("/tmp/one.png")),
            image_marker(Path::new("/tmp/two.jpg"))
        );
        let (text, images) = split_image_markers(&prompt);
        assert_eq!(text, "look at this\nand this");
        assert_eq!(
            images,
            vec![PathBuf::from("/tmp/one.png"), PathBuf::from("/tmp/two.jpg")]
        );
    }

    #[test]
    fn marker_labels_keep_only_the_file_name() {
        assert_eq!(
            marker_file_name("[image: /tmp/one/shot.png]"),
            Some("shot.png".to_string())
        );
        assert_eq!(marker_file_name("inline [image: /tmp/shot.png]"), None);
        assert_eq!(marker_file_name("[image: ]"), None);
    }

    #[test]
    fn file_markers_round_trip_and_label_the_file() {
        let prompt = format!("read this\n{}\n", file_marker(Path::new("/tmp/report.pdf")));
        let (text, files) = split_file_markers(&prompt);
        assert_eq!(text, "read this");
        assert_eq!(files, vec![PathBuf::from("/tmp/report.pdf")]);
        assert!(has_file_markers(&prompt));
        assert_eq!(
            attachment_marker("[file: /tmp/report.pdf]"),
            Some(("file", "report.pdf".to_string()))
        );
        assert_eq!(
            attachment_marker("[image: /tmp/shot.png]"),
            Some(("image", "shot.png".to_string()))
        );
    }

    #[test]
    fn file_validation_refuses_missing_and_empty_files() {
        let root = tempfile::tempdir().unwrap();
        assert!(validate_file_path(&root.path().join("missing.pdf")).is_err());
        let empty = root.path().join("empty.pdf");
        std::fs::File::create(&empty).unwrap();
        assert!(validate_file_path(&empty).is_err());
        let text = root.path().join("note.txt");
        std::fs::write(&text, "hello").unwrap();
        assert!(validate_file_path(&text).is_ok());
    }

    #[test]
    fn file_media_types_cover_common_documents() {
        assert_eq!(file_media_type(Path::new("report.pdf")), "application/pdf");
        assert_eq!(file_media_type(Path::new("note.txt")), "text/plain");
        assert_eq!(file_media_type(Path::new("data.json")), "application/json");
        assert_eq!(file_media_type(Path::new("table.csv")), "text/csv");
        assert_eq!(
            file_media_type(Path::new("binary.bin")),
            "application/octet-stream"
        );
    }

    #[test]
    fn a_file_inside_the_project_gets_a_relative_marker() {
        let root = tempfile::tempdir().unwrap();
        let inside = root.path().join("notes.txt");
        std::fs::write(&inside, "x").unwrap();
        assert_eq!(file_marker_for(root.path(), &inside), "[file: notes.txt]");
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path().join("out.txt");
        std::fs::write(&out, "x").unwrap();
        let marker = file_marker_for(root.path(), &out);
        assert!(
            marker.contains(outside.path().to_str().unwrap()),
            "{marker}"
        );
    }

    #[test]
    fn inline_marker_text_stays_literal() {
        let prompt = "the log says [image: /tmp/x.png] inline";
        let (text, images) = split_image_markers(prompt);
        assert_eq!(text, prompt);
        assert!(images.is_empty());
    }

    #[test]
    fn image_media_types_and_base64_payload_are_exact() {
        let root = tempfile::tempdir().unwrap();
        for (name, media_type) in [
            ("one.png", "image/png"),
            ("two.jpg", "image/jpeg"),
            ("three.jpeg", "image/jpeg"),
            ("four.gif", "image/gif"),
            ("five.webp", "image/webp"),
        ] {
            let path = root.path().join(name);
            std::fs::write(&path, b"png").unwrap();
            assert_eq!(image_media_type(&path).unwrap(), media_type);
            let (kind, payload) = read_image_base64(&path).unwrap();
            assert_eq!(kind, media_type);
            assert_eq!(payload, "cG5n");
        }
        assert!(image_media_type(&root.path().join("note.txt")).is_err());
        assert!(read_image_base64(&root.path().join("missing.png")).is_err());
    }

    #[test]
    fn image_validation_refuses_a_missing_non_image_and_empty_file() {
        let root = tempfile::tempdir().unwrap();
        assert!(validate_image_path(&root.path().join("missing.png")).is_err());

        let text = root.path().join("note.txt");
        std::fs::write(&text, "not an image").unwrap();
        assert!(validate_image_path(&text).is_err());

        let empty = root.path().join("empty.png");
        std::fs::File::create(&empty).unwrap();
        assert!(validate_image_path(&empty).is_err());

        let image = root.path().join("ok.webp");
        let mut file = std::fs::File::create(&image).unwrap();
        file.write_all(b"RIFF").unwrap();
        assert!(validate_image_path(&image).is_ok());
    }

    #[test]
    fn upload_names_keep_a_plain_safe_file_name() {
        assert_eq!(upload_file_name("Notes 2026.md").unwrap(), "Notes-2026.md");
        assert_eq!(upload_file_name("shot.PNG").unwrap(), "shot.png");
        assert!(upload_file_name("../secret.txt").is_err());
        assert!(upload_file_name(".env").is_err());
        assert!(upload_file_name("noextension").is_err());
        assert!(upload_file_name("").is_err());
        assert!(upload_file_name("a/b.txt").is_err());
        assert!(upload_file_name("x.weird name").is_err());
    }

    #[test]
    fn stage_upload_writes_bytes_under_the_home_and_marks_the_kind() {
        let home = tempfile::tempdir().unwrap();
        let staged = stage_upload(home.path(), "shot.png", "cG5n").unwrap();
        assert_eq!(staged.kind, "image");
        assert_eq!(staged.bytes, 3);
        assert_eq!(staged.name, "shot.png");
        assert_eq!(
            staged.path.parent().unwrap(),
            home.path().join(UPLOAD_DIR).as_path()
        );
        assert_eq!(std::fs::read(&staged.path).unwrap(), b"png");

        let doc = stage_upload(home.path(), "report.pdf", "aGVsbG8=").unwrap();
        assert_eq!(doc.kind, "file");
        assert_eq!(std::fs::read(&doc.path).unwrap(), b"hello");

        assert!(stage_upload(home.path(), "empty.txt", "").is_err());
        assert!(stage_upload(home.path(), "bad.txt", "not base64!!").is_err());
        assert!(stage_upload(home.path(), "../escape.txt", "aGVsbG8=").is_err());
    }
}
