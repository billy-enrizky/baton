//! Small Markdown renderer for assistant text. It deliberately covers the
//! shapes coding agents emit most often: level-aware headings, task and nested
//! lists, blockquotes, fenced code with a small syntax highlighter, inline
//! code, bold, italic, strikethrough, tables, and links. Unknown syntax stays
//! literal.

use super::COLORS;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::rc::Rc;

fn code_style() -> Style {
    Style::default().fg(COLORS.text).bg(COLORS.code_bg)
}

fn inline_code_style() -> Style {
    Style::default().fg(COLORS.secondary).bg(COLORS.code_bg)
}

fn code_token_style(color: Color) -> Style {
    code_style().fg(color)
}

fn flush_text(spans: &mut Vec<Span<'static>>, text: &mut String, style: &mut Option<Style>) {
    if !text.is_empty() {
        spans.push(Span::styled(
            std::mem::take(text),
            style.unwrap_or_default(),
        ));
    }
    *style = None;
}

/// Splits styled spans into rows no wider than `width` characters. Each row is
/// an exact terminal line, which keeps transcript scrolling deterministic.
fn wrap_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_text = String::new();
    let mut current_style: Option<Style> = None;
    let mut used = 0usize;

    for span in spans {
        let style = span.style;
        for character in span.content.chars() {
            if used >= width {
                flush_text(&mut current, &mut current_text, &mut current_style);
                lines.push(Line::from(std::mem::take(&mut current)));
                used = 0;
            }
            if current_style != Some(style) {
                flush_text(&mut current, &mut current_text, &mut current_style);
                current_style = Some(style);
            }
            current_text.push(character);
            used += 1;
        }
    }
    flush_text(&mut current, &mut current_text, &mut current_style);
    if !current.is_empty() || lines.is_empty() {
        lines.push(Line::from(current));
    }
    lines
}

fn push_plain(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if !text.is_empty() {
        spans.push(Span::styled(text.to_string(), style));
    }
}

fn inline_spans(line: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                push_plain(&mut spans, &plain, base);
                plain.clear();
                push_plain(&mut spans, &after[..end], base.add_modifier(Modifier::BOLD));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("__") {
            if let Some(end) = after.find("__") {
                push_plain(&mut spans, &plain, base);
                plain.clear();
                push_plain(&mut spans, &after[..end], base.add_modifier(Modifier::BOLD));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("~~") {
            if let Some(end) = after.find("~~") {
                push_plain(&mut spans, &plain, base);
                plain.clear();
                push_plain(
                    &mut spans,
                    &after[..end],
                    base.fg(COLORS.muted).add_modifier(Modifier::CROSSED_OUT),
                );
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                push_plain(&mut spans, &plain, base);
                plain.clear();
                push_plain(&mut spans, &after[..end], inline_code_style());
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('[') {
            if let Some(label_end) = after.find("](") {
                let url_start = label_end + 2;
                if let Some(url_end) = after[url_start..].find(')') {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    let label = &after[..label_end];
                    let url = &after[url_start..url_start + url_end];
                    push_plain(
                        &mut spans,
                        label,
                        base.fg(COLORS.secondary).add_modifier(Modifier::UNDERLINED),
                    );
                    if label != url {
                        push_plain(&mut spans, &format!(" ({url})"), base.fg(COLORS.muted));
                    }
                    rest = &after[url_start + url_end + 1..];
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('*') {
            if let Some(end) = after.find('*') {
                let inner = &after[..end];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                    && !inner.starts_with('*')
                    && plain
                        .chars()
                        .last()
                        .is_none_or(|character| !character.is_alphanumeric())
                {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    push_plain(&mut spans, inner, base.add_modifier(Modifier::ITALIC));
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('_') {
            if let Some(end) = after.find('_') {
                let inner = &after[..end];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                    && !inner.starts_with('_')
                    && plain
                        .chars()
                        .last()
                        .is_none_or(|character| !character.is_alphanumeric())
                {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    push_plain(&mut spans, inner, base.add_modifier(Modifier::ITALIC));
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        let character = rest.chars().next().expect("non-empty rest");
        plain.push(character);
        rest = &rest[character.len_utf8()..];
    }
    push_plain(&mut spans, &plain, base);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = trimmed.get(level..)?;
    let mut content = rest.strip_prefix(' ')?.trim_end();
    let without_closing = content.trim_end_matches('#');
    if without_closing.ends_with(' ') {
        content = without_closing.trim_end();
    }
    (!content.is_empty()).then_some((level, content))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Ordered,
    Todo(bool),
}

fn list_prefix(line: &str) -> Option<(String, ListKind, &str)> {
    let indent_len = line.len() - line.trim_start().len();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    for marker in ["- ", "* ", "+ "] {
        if let Some(content) = rest.strip_prefix(marker) {
            if let Some(task) = content.strip_prefix("[ ] ") {
                return Some((format!("{indent}☐ "), ListKind::Todo(false), task));
            }
            if let Some(task) = content
                .strip_prefix("[x] ")
                .or_else(|| content.strip_prefix("[X] "))
            {
                return Some((format!("{indent}☑ "), ListKind::Todo(true), task));
            }
            let depth = indent.chars().filter(|character| *character == ' ').count() / 2;
            let bullet = if depth == 0 { '•' } else { '◦' };
            return Some((format!("{indent}{bullet} "), ListKind::Bullet, content));
        }
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        if let Some(content) = rest.get(digits..).and_then(|tail| tail.strip_prefix(". ")) {
            return Some((
                format!("{indent}{}. ", &rest[..digits]),
                ListKind::Ordered,
                content,
            ));
        }
    }
    None
}

fn fenced_code_language(line: &str) -> Option<Option<&str>> {
    let trimmed = line.trim_start();
    let rest = trimmed
        .strip_prefix("```")
        .or_else(|| trimmed.strip_prefix("~~~"))?;
    let language = rest.split_whitespace().next().unwrap_or_default();
    Some((!language.is_empty()).then_some(language))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeLanguage {
    Rust,
    JavaScript,
    TypeScript,
    Python,
    Shell,
    Json,
    Toml,
    Yaml,
    Diff,
    Other,
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];
const JS_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "async", "await", "break", "class", "continue", "def", "del", "elif", "else",
    "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while", "with",
    "yield",
];
const SHELL_KEYWORDS: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
    "local", "readonly", "return", "then", "until", "while",
];
const JSON_KEYWORDS: &[&str] = &["false", "null", "true"];
const TOML_KEYWORDS: &[&str] = &["false", "true"];
const YAML_KEYWORDS: &[&str] = &["false", "null", "true"];

fn code_language(language: Option<&str>) -> CodeLanguage {
    match language
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" | "rust" => CodeLanguage::Rust,
        "js" | "javascript" | "jsx" => CodeLanguage::JavaScript,
        "ts" | "typescript" | "tsx" => CodeLanguage::TypeScript,
        "py" | "python" => CodeLanguage::Python,
        "sh" | "bash" | "zsh" | "shell" | "console" => CodeLanguage::Shell,
        "json" | "jsonc" => CodeLanguage::Json,
        "toml" => CodeLanguage::Toml,
        "yaml" | "yml" => CodeLanguage::Yaml,
        "diff" | "patch" => CodeLanguage::Diff,
        _ => CodeLanguage::Other,
    }
}

fn code_comment(language: CodeLanguage) -> Option<&'static str> {
    match language {
        CodeLanguage::Rust | CodeLanguage::JavaScript | CodeLanguage::TypeScript => Some("//"),
        CodeLanguage::Python | CodeLanguage::Shell | CodeLanguage::Toml | CodeLanguage::Yaml => {
            Some("#")
        }
        _ => None,
    }
}

fn code_keywords(language: CodeLanguage) -> &'static [&'static str] {
    match language {
        CodeLanguage::Rust => RUST_KEYWORDS,
        CodeLanguage::JavaScript | CodeLanguage::TypeScript => JS_KEYWORDS,
        CodeLanguage::Python => PYTHON_KEYWORDS,
        CodeLanguage::Shell => SHELL_KEYWORDS,
        CodeLanguage::Json => JSON_KEYWORDS,
        CodeLanguage::Toml => TOML_KEYWORDS,
        CodeLanguage::Yaml => YAML_KEYWORDS,
        _ => &[],
    }
}

fn is_code_word_start(character: char) -> bool {
    character.is_alphabetic() || character == '_'
}

fn is_code_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn flush_code_text(spans: &mut Vec<Span<'static>>, text: &mut String) {
    if !text.is_empty() {
        spans.push(Span::styled(std::mem::take(text), code_style()));
    }
}

fn quoted_code_end(chars: &[char], start: usize, quote: char) -> usize {
    let mut index = start + 1;
    while index < chars.len() {
        if chars[index] == '\\' {
            index = (index + 2).min(chars.len());
            continue;
        }
        if chars[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    chars.len()
}

fn highlight_diff_line(line: &str) -> Vec<Span<'static>> {
    let style = if line.starts_with("+++") || line.starts_with("---") {
        code_token_style(COLORS.secondary).add_modifier(Modifier::BOLD)
    } else if line.starts_with("@@") {
        code_token_style(COLORS.accent)
    } else if line.starts_with('+') {
        code_token_style(COLORS.success)
    } else if line.starts_with('-') {
        code_token_style(COLORS.error)
    } else {
        code_style()
    };
    vec![Span::styled(line.to_string(), style)]
}

fn highlight_code_line(line: &str, language: CodeLanguage) -> Vec<Span<'static>> {
    if language == CodeLanguage::Diff {
        return highlight_diff_line(line);
    }
    if language == CodeLanguage::Shell {
        if let Some(command) = line.strip_prefix("$ ") {
            return vec![
                Span::styled(
                    "$ ",
                    code_token_style(COLORS.success).add_modifier(Modifier::BOLD),
                ),
                Span::styled(command.to_string(), code_style()),
            ];
        }
    }

    let chars: Vec<char> = line.chars().collect();
    let first_nonspace = chars
        .iter()
        .position(|character| !character.is_whitespace())
        .unwrap_or(0);
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if let Some(marker) = code_comment(language) {
            let marker: Vec<char> = marker.chars().collect();
            let comments_here = chars[index..].starts_with(&marker)
                && (marker[0] != '#' || index == 0 || chars[index - 1].is_whitespace());
            if comments_here {
                flush_code_text(&mut spans, &mut plain);
                spans.push(Span::styled(
                    chars[index..].iter().collect::<String>(),
                    code_token_style(COLORS.muted).add_modifier(Modifier::ITALIC),
                ));
                break;
            }
        }

        let character = chars[index];
        if matches!(character, '"' | '\'' | '`')
            && (character != '\'' || language != CodeLanguage::Rust)
        {
            flush_code_text(&mut spans, &mut plain);
            let end = quoted_code_end(&chars, index, character);
            spans.push(Span::styled(
                chars[index..end].iter().collect::<String>(),
                code_token_style(COLORS.success),
            ));
            index = end;
            continue;
        }

        if character.is_ascii_digit()
            && (index == 0 || !is_code_word(chars[index.saturating_sub(1)]))
        {
            flush_code_text(&mut spans, &mut plain);
            let start = index;
            index += 1;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric()
                    || matches!(chars[index], '.' | '_' | 'x' | 'X'))
            {
                index += 1;
            }
            spans.push(Span::styled(
                chars[start..index].iter().collect::<String>(),
                code_token_style(COLORS.warning),
            ));
            continue;
        }

        if is_code_word_start(character) {
            flush_code_text(&mut spans, &mut plain);
            let start = index;
            index += 1;
            while index < chars.len() && is_code_word(chars[index]) {
                index += 1;
            }
            let word = chars[start..index].iter().collect::<String>();
            let next = chars[index..]
                .iter()
                .find(|character| !character.is_whitespace())
                .copied();
            let style = if code_keywords(language).contains(&word.as_str()) {
                code_token_style(COLORS.secondary).add_modifier(Modifier::BOLD)
            } else if next == Some('(')
                || (language == CodeLanguage::Shell && start == first_nonspace)
            {
                code_token_style(COLORS.accent)
            } else if matches!(language, CodeLanguage::Rust | CodeLanguage::TypeScript)
                && word.chars().next().is_some_and(char::is_uppercase)
            {
                code_token_style(COLORS.secondary)
            } else if start == first_nonspace
                && ((language == CodeLanguage::Toml && next == Some('='))
                    || (language == CodeLanguage::Yaml && next == Some(':')))
            {
                code_token_style(COLORS.accent)
            } else {
                code_style()
            };
            spans.push(Span::styled(word, style));
            continue;
        }

        plain.push(character);
        index += 1;
    }
    flush_code_text(&mut spans, &mut plain);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), code_style()));
    }
    spans
}

fn code_header_line(language: Option<&str>, width: usize) -> Line<'static> {
    let mut label = language
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("code");
    let label_width = width.saturating_sub(3);
    if label.chars().count() > label_width {
        label = &label[..label
            .char_indices()
            .nth(label_width)
            .map(|(index, _)| index)
            .unwrap_or(label.len())];
    }
    let badge = format!("{label} ");
    let used = 2 + badge.chars().count();
    let mut spans = vec![
        Span::styled("  ", code_style()),
        Span::styled(
            badge,
            Style::default()
                .fg(COLORS.secondary)
                .bg(COLORS.code_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if used < width {
        spans.push(Span::styled(
            "─".repeat(width - used),
            Style::default().fg(COLORS.border).bg(COLORS.code_bg),
        ));
    }
    Line::from(spans)
}

fn code_body_lines(line: &str, language: CodeLanguage, width: usize) -> Vec<Line<'static>> {
    let expanded = line.replace('\t', "    ");
    let wrapped = wrap_spans(
        highlight_code_line(&expanded, language),
        width.saturating_sub(2).max(1),
    );
    wrapped
        .into_iter()
        .map(|line| {
            let mut used = 2usize;
            let mut spans = vec![Span::styled("  ", code_style())];
            for span in line.spans {
                used += span.content.chars().count();
                spans.push(span);
            }
            if used < width {
                spans.push(Span::styled(" ".repeat(width - used), code_style()));
            }
            Line::from(spans)
        })
        .collect()
}

fn starts_markdown_block(line: &str, next: Option<&str>) -> bool {
    let trimmed = line.trim_start();
    if fenced_code_language(line).is_some()
        || heading(line).is_some()
        || list_prefix(line).is_some()
        || horizontal_rule(line)
        || trimmed.starts_with("> ")
    {
        return true;
    }
    table_cells(line).is_some()
        && next
            .and_then(table_cells)
            .is_some_and(|separator| table_separator(&separator))
}

fn starts_plain_paragraph(line: &str, next: Option<&str>) -> bool {
    !line.trim().is_empty()
        && line.trim_start().len() == line.len()
        && !starts_markdown_block(line, next)
}

fn horizontal_rule(line: &str) -> bool {
    let line = line.trim();
    if line.len() < 3 {
        return false;
    }
    ["-", "*", "_"].iter().any(|marker| {
        let mut chars = line.chars();
        chars.all(|character| character.to_string() == *marker)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnAlign {
    Left,
    Center,
    Right,
}

fn table_cells(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    let cells = trimmed
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect::<Vec<_>>();
    if cells.len() < 2 || cells.iter().all(|cell| cell.is_empty()) {
        return None;
    }
    Some(cells)
}

fn table_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let cell = cell.trim();
            let unsigned = cell.strip_prefix(':').unwrap_or(cell);
            let unsigned = unsigned.strip_suffix(':').unwrap_or(unsigned);
            unsigned.len() >= 3 && unsigned.chars().all(|character| character == '-')
        })
}

fn column_align(cell: &str) -> ColumnAlign {
    let trimmed = cell.trim();
    match (trimmed.starts_with(':'), trimmed.ends_with(':')) {
        (true, true) => ColumnAlign::Center,
        (false, true) => ColumnAlign::Right,
        _ => ColumnAlign::Left,
    }
}

fn cell_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    let push_word = |word: &str, lines: &mut Vec<String>, current: &mut String| {
        let word_len = word.chars().count();
        if current.is_empty() {
            if word_len <= width {
                current.push_str(word);
            } else {
                let mut chunk = String::new();
                for character in word.chars() {
                    if chunk.chars().count() == width {
                        lines.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(character);
                }
                *current = chunk;
            }
            return;
        }
        if current.chars().count() + 1 + word_len <= width {
            current.push(' ');
            current.push_str(word);
            return;
        }
        lines.push(std::mem::take(current));
        if word_len <= width {
            current.push_str(word);
        } else {
            let mut chunk = String::new();
            for character in word.chars() {
                if chunk.chars().count() == width {
                    lines.push(std::mem::take(&mut chunk));
                }
                chunk.push(character);
            }
            *current = chunk;
        }
    };
    for word in text.split_whitespace() {
        push_word(word, &mut lines, &mut current);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn pad_cell(text: &str, width: usize, align: ColumnAlign) -> String {
    let length = text.chars().count();
    if length >= width {
        return text.to_string();
    }
    let padding = width - length;
    match align {
        ColumnAlign::Left => format!("{text}{}", " ".repeat(padding)),
        ColumnAlign::Right => format!("{}{text}", " ".repeat(padding)),
        ColumnAlign::Center => {
            let left = padding / 2;
            let right = padding - left;
            format!("{}{text}{}", " ".repeat(left), " ".repeat(right))
        }
    }
}

fn table_row(
    cells: &[String],
    widths: &[usize],
    aligns: &[ColumnAlign],
    style: Style,
) -> Vec<Line<'static>> {
    let wrapped = widths
        .iter()
        .enumerate()
        .map(|(index, width)| {
            cell_lines(cells.get(index).map(String::as_str).unwrap_or(""), *width)
        })
        .collect::<Vec<_>>();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    let mut lines = Vec::new();
    for row in 0..height {
        let mut spans = Vec::new();
        for (column, width) in widths.iter().enumerate() {
            if column > 0 {
                spans.push(Span::styled(" │ ", Style::default().fg(COLORS.border)));
            }
            let text = wrapped[column].get(row).map(String::as_str).unwrap_or("");
            spans.push(Span::styled(pad_cell(text, *width, aligns[column]), style));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn render_table(
    header: &[String],
    aligns: &[ColumnAlign],
    rows: &[Vec<String>],
    width: usize,
) -> Option<Vec<Line<'static>>> {
    let columns = header.len();
    if columns == 0 {
        return None;
    }
    let fixed = 3 * (columns - 1);
    if width <= fixed + columns {
        return None;
    }
    let available = width - fixed;
    let mut widths = vec![3usize; columns];
    for row in std::iter::once(header).chain(rows.iter().map(Vec::as_slice)) {
        for (index, cell) in row.iter().enumerate().take(columns) {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }
    while widths.iter().sum::<usize>() > available {
        let Some((index, _)) = widths
            .iter()
            .enumerate()
            .filter(|(_, width)| **width > 3)
            .max_by_key(|(_, width)| **width)
        else {
            return None;
        };
        widths[index] -= 1;
    }
    let mut lines = table_row(
        header,
        &widths,
        aligns,
        Style::default()
            .fg(COLORS.accent)
            .add_modifier(Modifier::BOLD),
    );
    let mut separator = String::new();
    for (index, width) in widths.iter().enumerate() {
        if index > 0 {
            separator.push('─');
            separator.push('┼');
            separator.push('─');
        }
        separator.push_str(&"─".repeat(*width));
    }
    lines.push(Line::styled(separator, Style::default().fg(COLORS.border)));
    for row in rows {
        lines.extend(table_row(
            row,
            &widths,
            aligns,
            Style::default().fg(COLORS.text),
        ));
    }
    Some(lines)
}

/// Renders Markdown into terminal lines. Fence markers are removed, code keeps
/// its own tinted background, and every returned row is at most `width` cells.
pub fn render(text: &str, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let raw_lines = text
        .split('\n')
        .map(|raw| raw.strip_suffix('\r').unwrap_or(raw))
        .collect::<Vec<_>>();
    let mut lines = Vec::new();
    let mut in_code = false;
    let mut fence_kind = CodeLanguage::Other;
    let mut index = 0usize;
    while index < raw_lines.len() {
        let line = raw_lines[index];
        let trimmed = line.trim_start();
        if let Some(language) = fenced_code_language(line) {
            if in_code {
                in_code = false;
                fence_kind = CodeLanguage::Other;
            } else {
                in_code = true;
                fence_kind = code_language(language);
                lines.push(code_header_line(language, width));
            }
            index += 1;
            continue;
        }
        if in_code {
            lines.extend(code_body_lines(line, fence_kind, width));
            index += 1;
            continue;
        }
        if line.trim().is_empty() {
            lines.push(Line::default());
            index += 1;
            continue;
        }
        if let Some(header) = table_cells(line) {
            if let Some(separator) = raw_lines.get(index + 1).and_then(|line| table_cells(*line)) {
                if table_separator(&separator) {
                    let columns = header.len();
                    let aligns = (0..columns)
                        .map(|column| {
                            separator
                                .get(column)
                                .map(|cell| column_align(cell))
                                .unwrap_or(ColumnAlign::Left)
                        })
                        .collect::<Vec<_>>();
                    let mut rows = Vec::new();
                    let mut cursor = index + 2;
                    while cursor < raw_lines.len() {
                        let Some(cells) = table_cells(raw_lines[cursor]) else {
                            break;
                        };
                        if table_separator(&cells) {
                            break;
                        }
                        rows.push(cells);
                        cursor += 1;
                    }
                    if let Some(table) = render_table(&header, &aligns, &rows, width) {
                        lines.extend(table);
                        index = cursor;
                        continue;
                    }
                }
            }
        }
        if horizontal_rule(line) {
            lines.push(Line::styled(
                "─".repeat(width),
                Style::default().fg(COLORS.border),
            ));
            index += 1;
            continue;
        }
        if let Some((level, content)) = heading(line) {
            let (prefix, prefix_color, text_color) = match level {
                1 => ("▌ ", COLORS.accent, COLORS.accent),
                2 => ("▎ ", COLORS.secondary, COLORS.secondary),
                3 => ("▸ ", COLORS.accent, COLORS.text),
                _ => ("› ", COLORS.muted, COLORS.text),
            };
            lines.extend(wrap_spans(
                vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(prefix_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        content.to_string(),
                        Style::default().fg(text_color).add_modifier(Modifier::BOLD),
                    ),
                ],
                width,
            ));
            index += 1;
            continue;
        }
        if let Some(content) = trimmed.strip_prefix("> ") {
            let mut spans = vec![Span::styled("│ ", Style::default().fg(COLORS.border))];
            spans.extend(inline_spans(content, Style::default().fg(COLORS.muted)));
            lines.extend(wrap_spans(spans, width));
            index += 1;
            continue;
        }
        if let Some((prefix, kind, content)) = list_prefix(line) {
            let prefix_style = match kind {
                ListKind::Bullet => Style::default().fg(COLORS.accent),
                ListKind::Ordered => Style::default().fg(COLORS.secondary),
                ListKind::Todo(false) => Style::default().fg(COLORS.muted),
                ListKind::Todo(true) => Style::default().fg(COLORS.success),
            };
            let mut spans = vec![Span::styled(prefix, prefix_style)];
            spans.extend(inline_spans(content, Style::default().fg(COLORS.text)));
            lines.extend(wrap_spans(spans, width));
            index += 1;
            continue;
        }
        let mut paragraph = line.to_string();
        index += 1;
        while index < raw_lines.len()
            && !paragraph.ends_with("  ")
            && starts_plain_paragraph(raw_lines[index], raw_lines.get(index + 1).copied())
        {
            paragraph.push(' ');
            paragraph.push_str(raw_lines[index].trim());
            index += 1;
        }
        lines.extend(wrap_spans(
            inline_spans(&paragraph, Style::default().fg(COLORS.text)),
            width,
        ));
    }
    if lines.is_empty() {
        lines.push(Line::default());
    }
    lines
}

struct MarkdownCacheEntry {
    text: String,
    width: usize,
    lines: Rc<Vec<Line<'static>>>,
}

#[derive(Default)]
pub struct MarkdownCache {
    entries: Vec<MarkdownCacheEntry>,
}

impl MarkdownCache {
    pub fn render(&mut self, text: &str, width: usize) -> Rc<Vec<Line<'static>>> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.width == width && entry.text == text)
        {
            let entry = self.entries.remove(index);
            let lines = entry.lines.clone();
            self.entries.insert(0, entry);
            return lines;
        }
        let lines = Rc::new(render(text, width));
        self.entries.insert(
            0,
            MarkdownCacheEntry {
                text: text.to_string(),
                width,
                lines: lines.clone(),
            },
        );
        self.entries.truncate(16);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn strips_markdown_markers_and_styles_code() {
        let lines = render(
            "# Title\n\n- one **bold** and `code`\n\n```rust\nlet x = 1;\n```",
            80,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("Title"));
        assert!(!rendered.contains('#'));
        assert!(rendered.contains("• one bold and code"));
        assert!(rendered.contains("  let x = 1;"));
        assert!(!rendered.contains("```"));
        assert!(lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.style.bg == Some(COLORS.code_bg)));
    }

    #[test]
    fn wraps_every_row_to_the_requested_width() {
        let lines = render("alpha beta gamma delta", 8);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 8
        }));
        assert_eq!(text(&lines).replace('\n', ""), "alpha beta gamma delta");
    }

    #[test]
    fn renders_tables_with_alignment_and_removes_markdown_pipes() {
        let lines = render(
            "| Name | Value |\n| --- | ---: |\n| alpha | 1 |\n| beta | 22 |\n\nafter",
            40,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("Name"), "{rendered}");
        assert!(rendered.contains("alpha"), "{rendered}");
        assert!(rendered.contains("beta"), "{rendered}");
        assert!(
            rendered.contains("alpha │     1"),
            "right alignment: {rendered}"
        );
        assert!(rendered.contains("│"), "{rendered}");
        assert!(rendered.contains("┼"), "{rendered}");
        assert!(!rendered.contains("| ---"), "{rendered}");
        assert!(rendered.contains("after"), "{rendered}");
        assert!(
            lines.iter().all(|line| line
                .spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 40),
            "every table row stays within the width"
        );
    }

    #[test]
    fn narrow_tables_wrap_cells_without_exceeding_the_width() {
        let lines = render(
            "| Key | Detail |\n| --- | --- |\n| alpha | one two three four five |",
            24,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("alpha"), "{rendered}");
        assert!(rendered.contains("one two"), "{rendered}");
        assert!(rendered.contains("three"), "{rendered}");
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 24
        }));
    }

    #[test]
    fn plain_pipe_text_is_not_mistaken_for_a_table() {
        let rendered = text(&render("cmd | grep x\nnot a table", 80));
        assert!(rendered.contains("cmd | grep x"), "{rendered}");
        assert!(rendered.contains("not a table"), "{rendered}");
        assert!(!rendered.contains("┼"), "{rendered}");
    }

    #[test]
    fn links_keep_the_label_and_url_unless_they_match() {
        let rendered = text(&render("[docs](https://example.com)", 80));
        assert_eq!(rendered, "docs (https://example.com)");
        let file = text(&render("[src/main.rs](src/main.rs)", 80));
        assert_eq!(file, "src/main.rs");
    }

    #[test]
    fn soft_wrapped_paragraphs_reflow_to_the_terminal_width() {
        let lines = render(
            "A paragraph that the model\nwrapped early\nfor no reason.",
            80,
        );
        assert_eq!(lines.len(), 1, "{}", text(&lines));
        assert_eq!(
            text(&lines),
            "A paragraph that the model wrapped early for no reason."
        );
    }

    #[test]
    fn fenced_code_names_its_language_and_fills_the_row() {
        let lines = render("```rust\nlet x = 1;\n```", 24);
        let rendered = text(&lines);
        assert!(rendered.starts_with("  rust "), "{rendered}");
        let header = &lines[0];
        let header_width: usize = header.spans.iter().map(|span| span.content.width()).sum();
        assert_eq!(header_width, 24, "the language header fills the width");
        assert!(header
            .spans
            .iter()
            .all(|span| span.style.bg == Some(COLORS.code_bg)));
        let code_row = lines
            .iter()
            .find(|line| text(std::slice::from_ref(line)).contains("let x = 1;"))
            .expect("code row");
        let code_width: usize = code_row.spans.iter().map(|span| span.content.width()).sum();
        assert_eq!(code_width, 24, "the code band fills the width");
        assert!(code_row
            .spans
            .iter()
            .all(|span| span.style.bg == Some(COLORS.code_bg)));
    }

    #[test]
    fn a_long_code_language_label_is_clipped_to_the_width() {
        let lines = render(
            "```a-very-long-language-name-that-does-not-fit\nlet x = 1;\n```",
            16,
        );
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 16
        }));
    }

    #[test]
    fn headings_use_a_level_prefix_instead_of_hashes() {
        let rendered = text(&render("# One\n## Two\n### Three\n#### Four", 80));
        assert!(rendered.contains("▌ One"), "{rendered}");
        assert!(rendered.contains("▎ Two"), "{rendered}");
        assert!(rendered.contains("▸ Three"), "{rendered}");
        assert!(rendered.contains("› Four"), "{rendered}");
        assert!(!rendered.contains('#'), "{rendered}");
    }

    #[test]
    fn inline_italic_bold_and_strikethrough_carry_their_modifier() {
        let lines = render("*italic* **bold** ~~gone~~", 80);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing span {needle}: {spans:?}"))
        };
        assert!(span("italic").style.add_modifier.contains(Modifier::ITALIC));
        assert!(span("bold").style.add_modifier.contains(Modifier::BOLD));
        assert!(span("gone")
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT));
    }

    #[test]
    fn arithmetic_asterisks_and_snake_case_stay_literal() {
        let lines = render("2 * 3 * 4 and foo_bar_baz", 80);
        assert_eq!(text(&lines), "2 * 3 * 4 and foo_bar_baz");
        assert!(lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .all(|span| !span.style.add_modifier.contains(Modifier::ITALIC)));
    }

    #[test]
    fn task_lists_get_checkboxes_and_nested_bullets_use_a_smaller_marker() {
        let rendered = text(&render("- [ ] todo\n- [x] done\n  - nested", 80));
        assert!(rendered.contains("☐ todo"), "{rendered}");
        assert!(rendered.contains("☑ done"), "{rendered}");
        assert!(rendered.contains("  ◦ nested"), "{rendered}");
        assert!(!rendered.contains("[ ]"), "{rendered}");
        assert!(!rendered.contains("[x]"), "{rendered}");
    }

    #[test]
    fn rust_code_uses_distinct_token_colors() {
        let lines = render(
            "```rust\nlet answer = \"yes\"; // note\nfn main() { let n = 42; }\n```",
            80,
        );
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing span {needle}: {spans:?}"))
        };
        assert_eq!(span("let").style.fg, Some(COLORS.secondary));
        assert_eq!(span("\"yes\"").style.fg, Some(COLORS.success));
        assert_eq!(span("42").style.fg, Some(COLORS.warning));
        assert_eq!(span("// note").style.fg, Some(COLORS.muted));
        assert!(span("// note")
            .style
            .add_modifier
            .contains(Modifier::ITALIC));
        assert_eq!(span("main").style.fg, Some(COLORS.accent));
        assert!(spans
            .iter()
            .filter(|span| !span.content.is_empty())
            .all(|span| span.style.bg == Some(COLORS.code_bg)));
    }

    #[test]
    fn diff_code_tints_added_and_removed_lines() {
        let lines = render("```diff\n+added\n-removed\n```", 40);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        assert!(spans
            .iter()
            .any(|span| span.content == "+added" && span.style.fg == Some(COLORS.success)));
        assert!(spans
            .iter()
            .any(|span| span.content == "-removed" && span.style.fg == Some(COLORS.error)));
    }

    #[test]
    fn cache_reuses_the_same_markdown_and_width() {
        let mut cache = MarkdownCache::default();
        let first = cache.render("# title", 80);
        let second = cache.render("# title", 80);
        assert!(Rc::ptr_eq(&first, &second));
        let narrow = cache.render("# title", 20);
        assert!(!Rc::ptr_eq(&first, &narrow));
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn cache_stays_bounded() {
        let mut cache = MarkdownCache::default();
        for index in 0..20 {
            cache.render(&format!("# heading {index}"), 80);
        }
        assert_eq!(cache.entries.len(), 16);
    }
}
