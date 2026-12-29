//! Read-only project file previews for the TUI.
//!
//! A preview is a bounded snapshot, not a second editor. It resolves the path
//! inside the project root, decodes UTF-8 or UTF-16 text, rejects binary
//! content, expands tabs, and keeps a numbered copy for the overlay.

use anyhow::{bail, Context, Result};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::io::Read;
use std::path::Path;

pub const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_PREVIEW_LINES: usize = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub display: String,
    pub lines: Vec<String>,
    pub total_lines: usize,
    pub truncated: bool,
    pub line: Option<u64>,
    pub language: Option<&'static str>,
}

impl Preview {
    /// Numbered rows for the overlay. The target line gets an accent marker;
    /// the rest of the snapshot stays visually quiet.
    pub fn numbered_lines(&self) -> Vec<Line<'static>> {
        if self.lines.is_empty() {
            return vec![Line::styled(
                "      │ (empty file)",
                Style::default().fg(super::COLORS.muted),
            )];
        }
        self.lines
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let number = index + 1;
                let target = self.line == Some(number as u64);
                let gutter = if target {
                    Style::default()
                        .fg(super::COLORS.accent)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(super::COLORS.border)
                };
                let mut spans = vec![Span::styled(format!("{number:>5} │ "), gutter)];
                spans.extend(super::markdown::highlight_preview_line(text, self.language));
                Line::from(spans)
            })
            .collect()
    }
}

pub fn load(root: &Path, raw: &str, max_bytes: u64, max_lines: usize) -> Result<Preview> {
    let root = root
        .canonicalize()
        .with_context(|| format!("cannot resolve project root {}", root.display()))?;
    let literal = raw.trim();
    let (requested_line, target) =
        match crate::files::resolve_project_file(&root, Path::new(literal)) {
            Ok(target) => (None, target),
            Err(_) => {
                let (raw_path, requested_line) = crate::files::split_line_target(raw);
                let target = crate::files::resolve_project_file(&root, Path::new(&raw_path))?;
                (requested_line, target)
            }
        };
    read(&root, target, requested_line, max_bytes, max_lines)
}

/// Load a listed project file by its literal path with an optional line target, so a
/// filename holding a location mark (`notes:12`) is never reparsed on reload.
pub fn load_at(
    root: &Path,
    literal: &str,
    requested_line: Option<u64>,
    max_bytes: u64,
    max_lines: usize,
) -> Result<Preview> {
    let root = root
        .canonicalize()
        .with_context(|| format!("cannot resolve project root {}", root.display()))?;
    let target = crate::files::resolve_project_file(&root, Path::new(literal.trim()))?;
    read(&root, target, requested_line, max_bytes, max_lines)
}

fn read(
    root: &Path,
    target: std::path::PathBuf,
    requested_line: Option<u64>,
    max_bytes: u64,
    max_lines: usize,
) -> Result<Preview> {
    let display = target
        .strip_prefix(root)
        .unwrap_or(&target)
        .to_string_lossy()
        .to_string();
    let metadata = std::fs::metadata(&target)
        .with_context(|| format!("cannot inspect {}", target.display()))?;
    if max_bytes == 0 || max_lines == 0 {
        bail!("preview limits must be positive");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&target)
        .with_context(|| format!("cannot read {}", target.display()))?
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot read {}", target.display()))?;
    let byte_truncated = bytes.len() as u64 > max_bytes || metadata.len() > max_bytes;
    if bytes.len() as u64 > max_bytes {
        bytes.truncate(max_bytes as usize);
    }
    // A byte cap can cut a UTF-8 sequence or a UTF-16 code unit in half.
    // Drop at most four trailing bytes before giving up, so a valid prefix
    // still renders and a genuinely invalid file still fails closed.
    let mut decode_attempts = 0;
    let text = loop {
        match crate::text_input::decode(&bytes) {
            Ok(text) => break text,
            Err(_) if byte_truncated && decode_attempts < 4 && !bytes.is_empty() => {
                bytes.pop();
                decode_attempts += 1;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot decode {}", target.display()));
            }
        }
    };
    if text.contains('\0') {
        bail!("{} looks binary", display);
    }
    let mut lines = Vec::new();
    let mut total_lines = 0usize;
    for line in text.lines() {
        total_lines += 1;
        if lines.len() < max_lines {
            lines.push(expand_tabs(
                crate::sanitize::sanitize_terminal_text(line.trim_end_matches('\r')).as_ref(),
            ));
        }
    }
    let line_truncated = total_lines > lines.len();
    let line = requested_line.map(|line| {
        let max = total_lines.max(1) as u64;
        line.clamp(1, max)
    });
    let language = super::markdown::preview_language(&display);
    Ok(Preview {
        display,
        lines,
        total_lines,
        truncated: byte_truncated || line_truncated,
        line,
        language,
    })
}

fn expand_tabs(line: &str) -> String {
    let mut expanded = String::with_capacity(line.len());
    for character in line.chars() {
        if character == '\t' {
            expanded.push_str("    ");
        } else {
            expanded.push(character);
        }
    }
    expanded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn loads_a_relative_file_with_line_numbers_and_a_target() {
        let root = project();
        std::fs::write(root.path().join("src.rs"), "first\n\tsecond\nthird\n").unwrap();
        let preview = load(root.path(), "src.rs:2", MAX_PREVIEW_BYTES, 10).unwrap();
        assert_eq!(preview.display, "src.rs");
        assert_eq!(preview.total_lines, 3);
        assert_eq!(preview.line, Some(2));
        assert!(!preview.truncated);
        assert_eq!(preview.lines[1], "    second");
        let numbered = preview.numbered_lines();
        assert_eq!(numbered.len(), 3);
        assert_eq!(numbered[1].spans[0].content, "    2 │ ");
        assert_eq!(
            numbered[1].spans[0].style.fg,
            Some(super::super::COLORS.accent)
        );
    }

    #[test]
    fn a_listed_file_holding_a_location_suffix_opens_literally() {
        let root = project();
        std::fs::write(root.path().join("notes"), "wrong\nfile\n").unwrap();
        std::fs::write(root.path().join("notes#L12"), "literal\nsecond\n").unwrap();
        let preview = load(root.path(), "notes#L12", MAX_PREVIEW_BYTES, 10).unwrap();
        assert_eq!(preview.display, "notes#L12");
        assert_eq!(preview.line, None);
        assert_eq!(preview.lines, vec!["literal", "second"]);

        let at_line = load(root.path(), "notes#L12:2", MAX_PREVIEW_BYTES, 10).unwrap();
        assert_eq!(at_line.display, "notes#L12");
        assert_eq!(at_line.line, Some(2));
        assert_eq!(at_line.lines[1], "second");

        let split = load(root.path(), "notes:2", MAX_PREVIEW_BYTES, 10).unwrap();
        assert_eq!(split.display, "notes");
        assert_eq!(split.line, Some(2));
        assert_eq!(split.lines[1], "file");
    }

    #[test]
    fn reloading_a_listed_file_keeps_its_literal_name() {
        let root = project();
        std::fs::write(root.path().join("notes"), "wrong\nfile\nline3\n").unwrap();
        std::fs::write(root.path().join("notes:12"), "literal\nsecond\n").unwrap();
        let opened = load(root.path(), "notes:12", MAX_PREVIEW_BYTES, 10).unwrap();
        assert_eq!(opened.display, "notes:12");
        assert_eq!(opened.line, None);
        let reloaded =
            load_at(root.path(), &opened.display, Some(2), MAX_PREVIEW_BYTES, 10).unwrap();
        assert_eq!(reloaded.display, "notes:12");
        assert_eq!(reloaded.lines, vec!["literal", "second"]);
        assert_eq!(reloaded.line, Some(2));
    }

    #[test]
    fn refuses_a_path_outside_the_project() {
        let root = project();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let error = load(root.path(), outside.path().to_str().unwrap(), 1024, 10).unwrap_err();
        assert!(error.to_string().contains("outside"));
    }

    #[test]
    fn refuses_binary_content() {
        let root = project();
        std::fs::write(root.path().join("image.bin"), b"text\0binary").unwrap();
        let error = load(root.path(), "image.bin", 1024, 10).unwrap_err();
        assert!(error.to_string().contains("binary"));
    }

    #[test]
    fn marks_byte_and_line_truncation() {
        let root = project();
        std::fs::write(root.path().join("long.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let preview = load(root.path(), "long.txt", 6, 2).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.lines.len(), 2);
        assert!(preview.total_lines >= 2);
    }

    #[test]
    fn decodes_utf16_and_strips_terminal_controls() {
        let root = project();
        let mut bytes = vec![0xff, 0xfe];
        for unit in "safe\u{1b}[31m\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(root.path().join("utf16.txt"), bytes).unwrap();
        let preview = load(root.path(), "utf16.txt", 1024, 10).unwrap();
        assert_eq!(preview.total_lines, 1);
        assert!(!preview.lines[0].contains('\u{1b}'));
    }

    #[test]
    fn a_byte_cut_inside_a_multibyte_character_still_decodes() {
        let root = project();
        std::fs::write(root.path().join("unicode.txt"), "aé").unwrap();
        let preview = load(root.path(), "unicode.txt", 2, 10).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.lines, vec!["a"]);
    }

    #[test]
    fn rust_preview_colors_tokens_without_a_code_background() {
        let root = project();
        std::fs::write(
            root.path().join("main.rs"),
            "fn main() { let n = 42; } // note\n",
        )
        .unwrap();
        let preview = load(root.path(), "main.rs", 1024, 10).unwrap();
        assert_eq!(preview.language, Some("rust"));
        let line = &preview.numbered_lines()[0];
        let spans = &line.spans[1..];
        assert!(spans
            .iter()
            .any(|span| span.style.fg == Some(super::super::COLORS.secondary)));
        assert!(spans
            .iter()
            .any(|span| span.style.fg == Some(super::super::COLORS.warning)));
        assert!(spans.iter().all(|span| span.style.bg.is_none()));
    }

    #[test]
    fn plain_text_preview_stays_plain() {
        let root = project();
        std::fs::write(root.path().join("notes.txt"), "let n = 42; // note\n").unwrap();
        let preview = load(root.path(), "notes.txt", 1024, 10).unwrap();
        assert_eq!(preview.language, None);
        let line = &preview.numbered_lines()[0];
        assert!(line.spans[1..]
            .iter()
            .all(|span| span.style.fg == Some(super::super::COLORS.text)));
    }

    #[test]
    fn an_empty_file_has_an_explicit_row() {
        let root = project();
        std::fs::write(root.path().join("empty.txt"), "").unwrap();
        let preview = load(root.path(), "empty.txt", 1024, 10).unwrap();
        assert!(preview.lines.is_empty());
        let numbered = preview.numbered_lines();
        assert_eq!(numbered.len(), 1);
        assert!(numbered[0].to_string().contains("(empty file)"));
    }
}
