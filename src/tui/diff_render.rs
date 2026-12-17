//! Renders unified diffs in the codex style: a right-aligned line-number
//! gutter, a `+`/`-`/space sign, and tinted full-row backgrounds for added
//! and removed lines.
//!
//! Visual design ported from codex-rs `tui/src/diff_render.rs`
//! (openai/codex, Apache-2.0), simplified for baton: no syntax
//! highlighting and the dark palette only, since baton's theme is dark.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::rc::Rc;

use super::COLORS;

const TAB_REPLACEMENT: &str = "    ";

/// Rows a long diff keeps in the transcript before Ctrl+T expands it.
pub const PREVIEW_ROWS: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffLineKind {
    Insert,
    Delete,
    Context,
}

struct DiffRow {
    kind: DiffLineKind,
    line_number: usize,
    text: String,
}

struct DiffHunk {
    rows: Vec<DiffRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRowRef {
    pub path: String,
    pub line_number: usize,
    pub added: bool,
    pub removed: bool,
    pub text: String,
}

struct DiffFile {
    path: String,
    old_path: Option<String>,
    verb: &'static str,
    hunks: Vec<DiffHunk>,
    added: usize,
    removed: usize,
    max_line_number: usize,
    old_line: usize,
    new_line: usize,
}

struct DiffCacheEntry {
    diff: String,
    width: usize,
    lines: Rc<Vec<Line<'static>>>,
    preview: Rc<Vec<Line<'static>>>,
}

#[derive(Default)]
pub struct DiffCache {
    entries: Vec<DiffCacheEntry>,
}

impl DiffCache {
    pub fn render(&mut self, diff: &str, width: usize) -> Rc<Vec<Line<'static>>> {
        self.entry(diff, width).lines.clone()
    }

    /// The collapsed form: every changed file keeps its path and counts, and
    /// each file keeps a bounded preview of its rows.
    pub fn preview(&mut self, diff: &str, width: usize) -> Rc<Vec<Line<'static>>> {
        self.entry(diff, width).preview.clone()
    }

    fn entry(&mut self, diff: &str, width: usize) -> &DiffCacheEntry {
        let existing = self
            .entries
            .iter()
            .position(|entry| entry.width == width && entry.diff == diff);
        if let Some(index) = existing {
            let entry = self.entries.remove(index);
            self.entries.insert(0, entry);
            return &self.entries[0];
        }
        let lines = Rc::new(render_diff_lines(diff, width));
        let preview = Rc::new(render_diff_preview(diff, width, PREVIEW_ROWS));
        self.entries.insert(
            0,
            DiffCacheEntry {
                diff: diff.to_string(),
                width,
                lines,
                preview,
            },
        );
        self.entries.truncate(8);
        &self.entries[0]
    }
}

fn line_number_width(max_line_number: usize) -> usize {
    if max_line_number == 0 {
        1
    } else {
        max_line_number.to_string().len()
    }
}

fn parse_hunk_header(inner: &str) -> Option<(usize, usize)> {
    // inner is the "-12,3 +13,4" part of an @@ header
    let mut parts = inner.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let old_start = old.split(',').next()?.parse::<usize>().ok()?;
    let new_start = new.split(',').next()?.parse::<usize>().ok()?;
    Some((old_start, new_start))
}

fn parse_unified_diff(diff: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest
                .rsplit(' ')
                .next()
                .map(strip_prefix_b)
                .unwrap_or_else(|| rest.to_string());
            files.push(DiffFile {
                path,
                old_path: None,
                verb: "Edited",
                hunks: Vec::new(),
                added: 0,
                removed: 0,
                max_line_number: 0,
                old_line: 1,
                new_line: 1,
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if line.starts_with("new file mode") {
            file.verb = "Added";
        } else if line.starts_with("deleted file mode") {
            file.verb = "Deleted";
        } else if let Some(rest) = line.strip_prefix("rename from ") {
            file.verb = "Moved";
            file.old_path = Some(strip_prefix_a(rest.trim_end()));
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            file.verb = "Moved";
            file.path = strip_prefix_b(rest.trim_end());
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            // A deleted file names /dev/null on the new side; the path from
            // the diff header is the one the user needs.
            if file.hunks.is_empty() && rest.trim_end() != "/dev/null" {
                file.path = strip_prefix_b(rest.trim_end());
            }
        } else if let Some(rest) = line.strip_prefix("@@") {
            let inner = rest.split("@@").next().unwrap_or(rest).trim();
            if let Some((old_start, new_start)) = parse_hunk_header(inner) {
                file.hunks.push(DiffHunk { rows: Vec::new() });
                file.old_line = old_start.max(1);
                file.new_line = new_start.max(1);
                continue;
            }
        } else if let Some(hunk) = file.hunks.last_mut() {
            let (kind, text) = if let Some(text) = line.strip_prefix('+') {
                (DiffLineKind::Insert, text)
            } else if let Some(text) = line.strip_prefix('-') {
                (DiffLineKind::Delete, text)
            } else if let Some(text) = line.strip_prefix(' ') {
                (DiffLineKind::Context, text)
            } else {
                continue; // "\ No newline at end of file" and friends
            };
            let line_number = match kind {
                DiffLineKind::Insert => {
                    let number = file.new_line;
                    file.new_line += 1;
                    file.added += 1;
                    number
                }
                DiffLineKind::Delete => {
                    let number = file.old_line;
                    file.old_line += 1;
                    file.removed += 1;
                    number
                }
                DiffLineKind::Context => {
                    let number = file.new_line;
                    file.old_line += 1;
                    file.new_line += 1;
                    number
                }
            };
            file.max_line_number = file.max_line_number.max(line_number);
            hunk.rows.push(DiffRow {
                kind,
                line_number,
                text: text.replace('\t', TAB_REPLACEMENT),
            });
        }
    }
    files
}

fn strip_prefix_b(path: &str) -> String {
    path.strip_prefix("b/").unwrap_or(path).to_string()
}

fn strip_prefix_a(path: &str) -> String {
    path.strip_prefix("a/").unwrap_or(path).to_string()
}

fn counts_summary(added: usize, removed: usize) -> Vec<Span<'static>> {
    vec![
        Span::raw("("),
        Span::styled(format!("+{added}"), Style::default().fg(COLORS.success)),
        Span::raw(" "),
        Span::styled(format!("-{removed}"), Style::default().fg(COLORS.error)),
        Span::raw(")"),
    ]
}

/// Stable content fingerprint for persisted review notes. FNV-1a is not a
/// security hash; it only keeps an old note from attaching to a different diff
/// when a turn number is reused after rewind.
pub fn fingerprint(diff: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in diff.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Every line inside a hunk, including context. Review mode uses these for
/// display while notes remain anchored to added or removed rows.
pub fn review_rows(diff: &str) -> Vec<DiffRowRef> {
    let mut rows = Vec::new();
    for file in parse_unified_diff(diff) {
        for hunk in file.hunks {
            for row in hunk.rows {
                rows.push(DiffRowRef {
                    path: file.path.clone(),
                    line_number: row.line_number,
                    added: matches!(row.kind, DiffLineKind::Insert),
                    removed: matches!(row.kind, DiffLineKind::Delete),
                    text: row.text,
                });
            }
        }
    }
    rows
}

/// Renders a unified diff as terminal lines, codex style.
pub fn render_diff_lines(diff: &str, width: usize) -> Vec<Line<'static>> {
    let files = parse_unified_diff(diff);
    if files.is_empty() {
        return Vec::new();
    }
    let single = files.len() == 1;
    let mut out: Vec<Line<'static>> = vec![header_line(&files)];
    for (index, file) in files.iter().enumerate() {
        if index > 0 {
            out.push(Line::from(""));
        }
        if !single {
            out.push(file_header_line(file));
        }
        push_hunk_rows(&mut out, file, width, None);
    }
    out
}

/// The collapsed form. Every file keeps its path row, and the remaining rows
/// are split across files so a long change set still names what changed.
pub fn render_diff_preview(diff: &str, width: usize, max_rows: usize) -> Vec<Line<'static>> {
    let files = parse_unified_diff(diff);
    if files.is_empty() || max_rows == 0 {
        return Vec::new();
    }
    let mut out: Vec<Line<'static>> = vec![header_line(&files)];
    let budget = max_rows - 1;
    if let [file] = files.as_slice() {
        push_hunk_rows(&mut out, file, width, Some(budget));
        return out;
    }
    // A path row says more than a preview row, so every file is named before
    // any preview rows are spent.
    if budget < files.len() {
        let shown = budget.saturating_sub(1);
        for file in files.iter().take(shown) {
            out.push(file_header_line(file));
        }
        if budget > 0 {
            out.push(Line::styled(
                format!("  … {} more files", files.len() - shown),
                Style::default().add_modifier(Modifier::DIM),
            ));
        }
        return out;
    }
    let mut body = budget - files.len();
    let mut files_left = files.len();
    for file in &files {
        out.push(file_header_line(file));
        let share = if files_left <= 1 {
            body
        } else {
            body / files_left
        };
        let used = push_hunk_rows(&mut out, file, width, Some(share));
        body = body.saturating_sub(used);
        files_left -= 1;
    }
    out
}

fn header_line(files: &[DiffFile]) -> Line<'static> {
    let total_added: usize = files.iter().map(|file| file.added).sum();
    let total_removed: usize = files.iter().map(|file| file.removed).sum();
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let dim = Style::default().add_modifier(Modifier::DIM);
    let mut header: Vec<Span<'static>> = vec![Span::styled("• ", dim)];
    if let [file] = files {
        header.push(Span::styled(file.verb, bold));
        header.push(Span::raw(" "));
        if let Some(old) = &file.old_path {
            header.push(Span::raw(
                crate::sanitize::sanitize_terminal_text(old).into_owned(),
            ));
            header.push(Span::raw(" -> "));
        }
        header.push(Span::raw(
            crate::sanitize::sanitize_terminal_text(&file.path).into_owned(),
        ));
        header.push(Span::raw(" "));
        header.extend(counts_summary(file.added, file.removed));
    } else {
        header.push(Span::styled("Edited", bold));
        header.push(Span::raw(format!(" {} files ", files.len())));
        header.extend(counts_summary(total_added, total_removed));
    }
    Line::from(header)
}

fn file_header_line(file: &DiffFile) -> Line<'static> {
    let dim = Style::default().add_modifier(Modifier::DIM);
    let mut row: Vec<Span<'static>> = vec![Span::styled("  └ ", dim)];
    if file.verb != "Edited" {
        row.push(Span::styled(
            file.verb,
            Style::default().add_modifier(Modifier::BOLD),
        ));
        row.push(Span::raw(" "));
    }
    if let Some(old) = &file.old_path {
        row.push(Span::raw(
            crate::sanitize::sanitize_terminal_text(old).into_owned(),
        ));
        row.push(Span::raw(" -> "));
    }
    row.push(Span::raw(
        crate::sanitize::sanitize_terminal_text(&file.path).into_owned(),
    ));
    row.push(Span::raw(" "));
    row.extend(counts_summary(file.added, file.removed));
    Line::from(row)
}

/// Writes one file's hunk rows and returns how many terminal rows it used.
/// `budget` bounds the rows at a diff-row boundary, so a wrapped row is never
/// split across the budget.
fn push_hunk_rows(
    out: &mut Vec<Line<'static>>,
    file: &DiffFile,
    width: usize,
    budget: Option<usize>,
) -> usize {
    let dim = Style::default().add_modifier(Modifier::DIM);
    let gutter_style = Style::default().add_modifier(Modifier::DIM);
    let gutter_width = line_number_width(file.max_line_number).max(1);
    let available = width.saturating_sub(gutter_width + 2).max(1);
    let language = super::markdown::preview_language(&file.path);
    let mut used = 0usize;
    for (hunk_index, hunk) in file.hunks.iter().enumerate() {
        if hunk_index > 0 {
            if budget.is_some_and(|budget| used >= budget) {
                return used;
            }
            let spacer = format!("{:width$} ", "", width = gutter_width);
            out.push(Line::from(vec![
                Span::styled(spacer, gutter_style),
                Span::styled("⋮", dim),
            ]));
            used += 1;
        }
        for row in &hunk.rows {
            let (line_bg, content_fg) = match row.kind {
                DiffLineKind::Insert => (Some(COLORS.diff_add_bg), COLORS.success),
                DiffLineKind::Delete => (Some(COLORS.diff_del_bg), COLORS.error),
                DiffLineKind::Context => (None, COLORS.text),
            };
            let sign = match row.kind {
                DiffLineKind::Insert => '+',
                DiffLineKind::Delete => '-',
                DiffLineKind::Context => ' ',
            };
            let number_prefix = Span::styled(
                format!("{:>width$} ", row.line_number, width = gutter_width),
                gutter_style,
            );
            let content_style = Style::default().fg(content_fg);
            let text = crate::sanitize::sanitize_terminal_text(&row.text);
            let content = match language {
                Some(language) => super::markdown::highlight_preview_line(&text, Some(language)),
                None => vec![Span::styled(text.into_owned(), content_style)],
            };
            let rows = wrap_content_spans(content, available);
            if budget.is_some_and(|budget| used + rows.len() > budget) {
                return used;
            }
            let wrapped = rows.len();
            for (row_index, row_spans) in rows.into_iter().enumerate() {
                let mut spans = if row_index == 0 {
                    vec![
                        number_prefix.clone(),
                        Span::styled(sign.to_string(), content_style),
                    ]
                } else {
                    vec![Span::styled(
                        format!("{:width$}  ", "", width = gutter_width),
                        gutter_style,
                    )]
                };
                spans.extend(row_spans);
                let mut line = Line::from(spans);
                if let Some(bg) = line_bg {
                    line = line.style(Style::default().bg(bg));
                }
                out.push(line);
            }
            used += wrapped;
        }
    }
    used
}

/// Splits highlighted content into rows of at most `width` display columns.
/// Every glyph stays whole, and a glyph wider than the row still makes
/// progress so wrapping cannot stall.
fn wrap_content_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Vec<Span<'static>>> {
    let width = width.max(1);
    if spans.is_empty() {
        return vec![Vec::new()];
    }
    let mut rows = Vec::new();
    let mut remaining = spans;
    while !remaining.is_empty() {
        let (prefix, suffix, used) = super::markdown::take_prefix_by_width(&remaining, width);
        if used > 0 {
            rows.push(prefix);
            remaining = suffix;
            continue;
        }
        let mut first = true;
        let mut head = Vec::new();
        let mut tail = Vec::new();
        for span in remaining {
            for character in span.content.chars() {
                if first {
                    head.push(Span::styled(character.to_string(), span.style));
                    first = false;
                } else {
                    tail.push(Span::styled(character.to_string(), span.style));
                }
            }
        }
        rows.push(head);
        remaining = tail;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "diff --git a/notes.txt b/notes.txt\nindex 700..de2 100644\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1,3 +1,3 @@\n context line\n-old line\n+new line\n+another new line\n";

    #[test]
    fn renderer_strips_control_sequences_from_paths_and_lines() {
        let diff = "diff --git a/evil\u{1b}[2J.txt b/evil\u{1b}[2J.txt\n--- a/evil\u{1b}[2J.txt\n+++ b/evil\u{1b}[2J.txt\n@@ -1 +1 @@\n-old\n+\u{1b}[31mred\n";
        let lines = render_diff_lines(diff, 80);
        let text = lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.content.as_ref()))
            .collect::<String>();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(text.contains("evil\u{fffd}[2J.txt"), "{text:?}");
        assert!(text.contains("\u{fffd}[31mred"), "{text:?}");
    }

    #[test]
    fn parses_files_counts_and_line_numbers() {
        let files = parse_unified_diff(SAMPLE);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "notes.txt");
        assert_eq!(files[0].verb, "Edited");
        assert_eq!(files[0].added, 2);
        assert_eq!(files[0].removed, 1);
        assert_eq!(files[0].hunks.len(), 1);
        assert_eq!(files[0].hunks[0].rows.len(), 4);
        assert_eq!(
            files[0].hunks[0].rows[1].line_number, 2,
            "delete keeps the old number"
        );
        assert_eq!(
            files[0].hunks[0].rows[2].line_number, 2,
            "insert reuses the new-file number"
        );
    }

    #[test]
    fn renders_codex_style_rows() {
        let lines = render_diff_lines(SAMPLE, 80);
        let text: Vec<String> = lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.clone()).collect())
            .collect();
        assert!(
            text[0].starts_with("• Edited notes.txt (+2 -1)"),
            "header: {}",
            text[0]
        );
        // gutter: right-aligned number, space, sign, content
        assert_eq!(text[1], "1  context line");
        assert_eq!(text[2], "2 -old line");
        assert_eq!(text[3], "2 +new line");
        assert_eq!(text[4], "3 +another new line");
    }

    #[test]
    fn added_rows_carry_green_text_on_tinted_background() {
        let lines = render_diff_lines(SAMPLE, 80);
        let added = &lines[3];
        assert_eq!(added.style.bg, Some(COLORS.diff_add_bg));
        let sign = &added.spans[1];
        assert_eq!(sign.content, "+");
        assert_eq!(sign.style.fg, Some(COLORS.success));
        let removed = &lines[2];
        assert_eq!(removed.style.bg, Some(COLORS.diff_del_bg));
        assert_eq!(removed.spans[1].style.fg, Some(COLORS.error));
    }

    #[test]
    fn code_files_keep_syntax_colors_inside_tinted_rows() {
        let diff = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-let old = 1;\n+let answer = \"yes\"; // note\n";
        let lines = render_diff_lines(diff, 80);
        let added = lines
            .iter()
            .find(|line| line_text(line).starts_with("1 +"))
            .expect("added row");
        assert_eq!(line_text(added), "1 +let answer = \"yes\"; // note");
        assert_eq!(
            added.style.bg,
            Some(COLORS.diff_add_bg),
            "the row keeps its change tint"
        );
        assert_eq!(added.spans[1].content, "+");
        assert_eq!(added.spans[1].style.fg, Some(COLORS.success));
        let keyword = added
            .spans
            .iter()
            .find(|span| span.content == "let")
            .expect("keyword span");
        assert_eq!(keyword.style.fg, Some(COLORS.secondary));
        assert!(keyword.style.add_modifier.contains(Modifier::BOLD));
        let string = added
            .spans
            .iter()
            .find(|span| span.content == "\"yes\"")
            .expect("string span");
        assert_eq!(string.style.fg, Some(COLORS.success));
        let comment = added
            .spans
            .iter()
            .find(|span| span.content == "// note")
            .expect("comment span");
        assert_eq!(comment.style.fg, Some(COLORS.muted));
        assert!(
            added.spans.iter().all(|span| span.style.bg.is_none()),
            "token backgrounds would hide the row tint"
        );
    }

    #[test]
    fn blank_diff_rows_still_render_their_sign() {
        let diff = "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,2 @@\n context\n+\n";
        let text: Vec<String> = render_diff_lines(diff, 80).iter().map(line_text).collect();
        assert!(text.iter().any(|line| line == "2 +"), "{text:?}");
    }

    #[test]
    fn a_deleted_file_keeps_its_old_path() {
        let diff = "diff --git a/old.rs b/old.rs\ndeleted file mode 100644\n--- a/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-y\n";
        let text: Vec<String> = render_diff_lines(diff, 80).iter().map(line_text).collect();
        assert!(
            text.iter()
                .any(|line| line.contains("Deleted") && line.contains("old.rs")),
            "{text:?}"
        );
        assert!(
            !text.iter().any(|line| line.contains("/dev/null")),
            "{text:?}"
        );
    }

    #[test]
    fn a_multi_file_diff_names_each_files_operation() {
        let diff = "diff --git a/new.rs b/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+x\ndiff --git a/old.rs b/old.rs\ndeleted file mode 100644\n--- a/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-y\n";
        let text: Vec<String> = render_diff_lines(diff, 80).iter().map(line_text).collect();
        assert!(
            text.iter()
                .any(|line| line.contains("Added") && line.contains("new.rs")),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|line| line.contains("Deleted") && line.contains("old.rs")),
            "{text:?}"
        );
    }

    #[test]
    fn a_moved_file_names_both_paths() {
        let diff = "diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n";
        let text: Vec<String> = render_diff_lines(diff, 80).iter().map(line_text).collect();
        assert!(
            text.iter().any(|line| {
                line.contains("Moved") && line.contains("old.rs") && line.contains("new.rs")
            }),
            "{text:?}"
        );
    }

    #[test]
    fn review_rows_expose_file_line_and_side() {
        let rows: Vec<_> = review_rows(SAMPLE)
            .into_iter()
            .filter(|row| row.added || row.removed)
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].path, "notes.txt");
        assert_eq!(rows[0].line_number, 2);
        assert!(rows[0].removed);
        assert!(!rows[0].added);
        assert_eq!(rows[0].text, "old line");
        assert!(rows[1].added);
        assert_eq!(rows[2].line_number, 3);
        assert_eq!(rows[2].text, "another new line");
    }

    #[test]
    fn hunk_separator_and_wrapping() {
        let two_hunks = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n@@ -10 +10 @@\n-c\n+d\n";
        let lines = render_diff_lines(two_hunks, 80);
        let text: Vec<String> = lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.clone()).collect())
            .collect();
        assert!(
            text.iter().any(|line| line.ends_with("⋮")),
            "hunk separator rendered"
        );

        let long =
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n+abcdefghijklmnopqrstuvwxyz\n";
        let lines = render_diff_lines(long, 12);
        let text: Vec<String> = lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.clone()).collect())
            .collect();
        assert!(text[1].ends_with("+abcdefghi"), "first chunk: {}", text[1]);
        assert!(
            text[2].starts_with("   "),
            "continuation keeps the gutter indent: {}",
            text[2]
        );
        assert!(text[2].ends_with("jklmnopqr"), "second chunk: {}", text[2]);
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.clone()).collect()
    }

    const THREE_FILES: &str = "diff --git a/alpha.rs b/alpha.rs\n--- a/alpha.rs\n+++ b/alpha.rs\n@@ -1,2 +1,2 @@\n-a1\n+a2\n-a3\n+a4\ndiff --git a/beta.rs b/beta.rs\n--- a/beta.rs\n+++ b/beta.rs\n@@ -1 +1 @@\n-b1\n+b2\ndiff --git a/gamma.rs b/gamma.rs\n--- a/gamma.rs\n+++ b/gamma.rs\n@@ -1 +1 @@\n-c1\n+c2\n";

    #[test]
    fn preview_keeps_every_file_path_and_bounds_the_rows() {
        let preview = render_diff_preview(THREE_FILES, 80, PREVIEW_ROWS);
        assert!(preview.len() <= PREVIEW_ROWS, "{} rows", preview.len());
        let text: Vec<String> = preview.iter().map(line_text).collect();
        for path in ["alpha.rs", "beta.rs", "gamma.rs"] {
            assert!(
                text.iter().any(|line| line.contains(path)),
                "the preview dropped {path}: {text:?}"
            );
        }
        assert!(text[0].contains("Edited 3 files"), "{}", text[0]);
        for marker in ["a2", "b2", "c2"] {
            assert!(
                text.iter()
                    .any(|line| line.contains('+') && line.ends_with(marker)),
                "the preview dropped {marker}: {text:?}"
            );
        }
    }

    #[test]
    fn preview_of_a_single_file_is_a_head_prefix() {
        let added = (0..16)
            .map(|index| format!("+line-{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = format!(
            "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1,16 @@\n{added}\n"
        );
        let full = render_diff_lines(&diff, 80);
        let preview = render_diff_preview(&diff, 80, PREVIEW_ROWS);
        assert_eq!(preview.len(), PREVIEW_ROWS);
        assert!(preview.len() < full.len());
        let preview_text: Vec<String> = preview.iter().map(line_text).collect();
        assert!(
            preview_text[0].contains("Edited notes.txt"),
            "{}",
            preview_text[0]
        );
        assert!(preview_text.iter().any(|line| line.contains("line-0")));
        assert!(!preview_text.iter().any(|line| line.contains("line-15")));
    }

    #[test]
    fn preview_caps_the_file_list_when_paths_alone_fill_the_rows() {
        let mut diff = String::new();
        for index in 0..20 {
            diff.push_str(&format!(
                "diff --git a/f{index}.rs b/f{index}.rs\n--- a/f{index}.rs\n+++ b/f{index}.rs\n@@ -1 +1 @@\n-a\n+b\n"
            ));
        }
        let preview = render_diff_preview(&diff, 80, PREVIEW_ROWS);
        assert!(preview.len() <= PREVIEW_ROWS, "{} rows", preview.len());
        let text: Vec<String> = preview.iter().map(line_text).collect();
        assert!(
            text.iter().any(|line| line.contains("more files")),
            "the preview must say how many files it could not name: {text:?}"
        );
        assert!(text.iter().any(|line| line.contains("f0.rs")));
    }

    #[test]
    fn cache_preview_matches_the_preview_renderer() {
        let mut cache = DiffCache::default();
        let first = cache.preview(THREE_FILES, 80);
        let second = cache.preview(THREE_FILES, 80);
        assert!(Rc::ptr_eq(&first, &second));
        assert!(Rc::ptr_eq(
            &cache.render(THREE_FILES, 80),
            &cache.render(THREE_FILES, 80)
        ));
        assert_eq!(cache.entries.len(), 1, "one entry holds both forms");
    }

    #[test]
    fn cache_reuses_the_same_diff_and_width() {
        let mut cache = DiffCache::default();
        let first = cache.render(SAMPLE, 80);
        let second = cache.render(SAMPLE, 80);
        assert!(Rc::ptr_eq(&first, &second));
        let narrow = cache.render(SAMPLE, 40);
        assert!(!Rc::ptr_eq(&first, &narrow));
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn cache_stays_bounded() {
        let mut cache = DiffCache::default();
        for index in 0..10 {
            let diff = format!(
                "diff --git a/f{index} b/f{index}\n--- a/f{index}\n+++ b/f{index}\n@@ -1 +1 @@\n-a\n+b\n"
            );
            cache.render(&diff, 80);
        }
        assert_eq!(cache.entries.len(), 8);
    }
}
