//! Project file discovery and editor launch for terminal quick-open.

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::doctor;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_FILES: usize = 20_001;

const HIDDEN_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".next",
    ".nuxt",
    ".cache",
    ".stably",
    ".yarn",
    ".pnpm-store",
    ".terraform",
    ".npm",
    ".npm-global",
    ".gvfs",
    ".venv",
];
const ROOT_HIDDEN_DIRS: &[&str] = &["target"];
const HIDDEN_PATHS: &[&str] = &[".local/share"];

#[derive(Debug, Clone, Copy)]
pub struct FileOptions<'a> {
    pub query: Option<&'a str>,
    pub limit: usize,
    pub include_ignored: bool,
    /// Most recently picked paths, newest first.
    pub recent: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileListing {
    pub files: Vec<String>,
    pub truncated: bool,
    pub capped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorCommand {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Debug, Default)]
struct CandidateSet {
    items: Vec<String>,
    truncated: bool,
}

impl EditorCommand {
    pub fn shell_line(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(shell_quote)
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn run(&self, cwd: &Path) -> Result<()> {
        let status = Command::new(&self.program)
            .args(&self.args)
            .current_dir(cwd)
            .status()
            .with_context(|| format!("cannot launch editor {}", self.program))?;
        if !status.success() {
            anyhow::bail!("editor {} exited with {status}", self.program);
        }
        Ok(())
    }
}

pub fn list_files(root: &Path, options: FileOptions<'_>) -> Result<FileListing> {
    if !root.is_dir() {
        anyhow::bail!("not a directory: {}", root.display());
    }
    let query = options.query.map(str::trim).unwrap_or("").to_lowercase();
    let tokens = query.split_whitespace().collect::<Vec<_>>();
    let candidate_set = if let Some(rg) = doctor::find_executable("rg") {
        list_with_rg(root, &rg, options.include_ignored, &tokens)?
    } else {
        list_with_git(root, options.include_ignored, &tokens).context(
            "baton files needs ripgrep (rg) or a git repository; install ripgrep or run inside git",
        )?
    };
    let capped = candidate_set.truncated;
    let recent = options
        .recent
        .iter()
        .enumerate()
        .map(|(index, path)| (path.to_lowercase(), index))
        .collect::<std::collections::HashMap<_, _>>();
    let mut candidates = rank_candidates_with_recent(candidate_set.items, options.query, &recent);
    let truncated = capped || candidates.len() > options.limit;
    candidates.truncate(options.limit);
    Ok(FileListing {
        files: candidates,
        truncated,
        capped,
    })
}

/// Canonical directory key for the recent-file list.
pub fn recent_project_key(cwd: &str) -> String {
    std::fs::canonicalize(cwd)
        .unwrap_or_else(|_| PathBuf::from(cwd))
        .to_string_lossy()
        .to_string()
}

pub fn resolve_project_file(root: &Path, path: &Path) -> Result<PathBuf> {
    let root = root
        .canonicalize()
        .with_context(|| format!("cannot resolve -C directory {}", root.display()))?;
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let target = joined
        .canonicalize()
        .with_context(|| format!("file does not exist: {}", joined.display()))?;
    if !target.starts_with(&root) {
        anyhow::bail!("path is outside the -C directory: {}", path.display());
    }
    if !target.is_file() {
        anyhow::bail!("not a file: {}", path.display());
    }
    Ok(target)
}

pub fn editor_from_values(visual: Option<&str>, editor: Option<&str>) -> Option<String> {
    [visual, editor]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .map(str::to_string)
}

pub fn editor_from_env() -> Option<String> {
    editor_from_values(
        std::env::var("VISUAL").ok().as_deref(),
        std::env::var("EDITOR").ok().as_deref(),
    )
}

pub fn build_open_command(editor: &str, path: &Path) -> Result<EditorCommand> {
    build_open_command_at_line(editor, path, None)
}

pub fn build_open_command_at_line(
    editor: &str,
    path: &Path,
    line: Option<u64>,
) -> Result<EditorCommand> {
    let mut words = split_command_line(editor)?;
    if words.is_empty() {
        anyhow::bail!("VISUAL or EDITOR is empty");
    }
    let program = words.remove(0);
    if let Some(line) = line {
        match editor_program_name(&program).as_str() {
            "code" | "code-insiders" | "codium" | "cursor" | "windsurf" => {
                words.push("--goto".into());
                words.push(format!("{}:{line}", path.to_string_lossy()));
            }
            "vim" | "vi" | "view" | "gvim" | "mvim" | "nvim" | "emacs" | "emacsclient" | "nano" => {
                words.push(format!("+{line}"));
                words.push(path.to_string_lossy().into_owned());
            }
            _ => words.push(format!("{}:{line}", path.to_string_lossy())),
        }
    } else {
        words.push(path.to_string_lossy().into_owned());
    }
    Ok(EditorCommand {
        program,
        args: words,
    })
}

fn editor_program_name(program: &str) -> String {
    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    name
}

/// Split a quick-open location suffix from a path: `path:line`, `path:line:col`,
/// `path(line,col)`, `path#L12` (with an optional column or range), and
/// `path:line-endLine` ranges, allowing one trailing colon. A range opens at its
/// first line, and a zero column keeps the line. A literal colon is escaped as `\:`.
pub fn split_line_target(query: &str) -> (String, Option<u64>) {
    let trimmed = query.trim();
    match parse_line_target(trimmed) {
        Some(parsed) => (unescape_line_path(parsed.path), Some(parsed.line)),
        None => (unescape_line_path(trimmed), None),
    }
}

/// If the query names a listed file, either exactly or with a tool-location suffix
/// that still ranks a listed file holding the mark, keep the query whole instead of
/// splitting the suffix as a line target.
pub fn prefer_listed_line_target(query: &str, entries: &[String]) -> (String, Option<u64>) {
    let trimmed = query.trim();
    let Some(parsed) = parse_line_target(trimmed) else {
        return (unescape_line_path(trimmed), None);
    };
    let unescaped = unescape_line_path(trimmed);
    let matches = |candidate: &str| {
        entries.iter().any(|entry| entry == candidate)
            || parsed.mark.is_some_and(|mark| {
                entries
                    .iter()
                    .any(|entry| entry.contains(mark) && path_matches_query(entry, candidate))
            })
    };
    if matches(trimmed) {
        (trimmed.to_string(), None)
    } else if matches(&unescaped) {
        (unescaped, None)
    } else {
        (unescape_line_path(parsed.path), Some(parsed.line))
    }
}

struct ParsedLineTarget<'a> {
    path: &'a str,
    line: u64,
    /// The delimiter of a tool-location shape: `,` for `path(3,5)`, `#` for `path#L12`,
    /// and `:` for a `path:12-20` range. Plain `path:line` shapes carry none.
    mark: Option<char>,
}

fn parse_line_target(query: &str) -> Option<ParsedLineTarget<'_>> {
    let trimmed = query.trim();
    let candidate = trimmed.strip_suffix(':').unwrap_or(trimmed);
    // Tool shapes come first: `path:12:5-18:10` also ends in `:10`.
    let parsed = parse_tool_location(candidate).or_else(|| parse_plain_location(candidate))?;
    let path = parsed.path.trim();
    // An escaped trailing colon (`notes\::12`) is part of a POSIX filename;
    // only an unescaped trailing colon (`notes::12`) is ambiguous.
    if path.is_empty() || (path.ends_with(':') && !path.ends_with("\\:")) {
        return None;
    }
    // `C:12` may name a drive, but `a#L12` and `a(3,5)` can only name a file.
    let is_drive = trimmed.as_bytes().get(1) == Some(&b':')
        && trimmed
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && path.chars().count() == 1;
    if is_drive {
        return None;
    }
    Some(ParsedLineTarget {
        path,
        line: parsed.line,
        mark: parsed.mark,
    })
}

fn parse_tool_location(text: &str) -> Option<ParsedLineTarget<'_>> {
    parse_paren_location(text)
        .or_else(|| parse_hash_location(text))
        .or_else(|| parse_range_location(text))
}

fn parse_paren_location(text: &str) -> Option<ParsedLineTarget<'_>> {
    let body = text.strip_suffix(')')?;
    let open = body.rfind('(')?;
    let (line_digits, column_digits) = body[open + 1..].split_once(',')?;
    if !all_ascii_digits(column_digits) {
        return None;
    }
    let line = parse_positive_position(line_digits)?;
    Some(ParsedLineTarget {
        path: &body[..open],
        line,
        mark: Some(','),
    })
}

fn parse_hash_location(text: &str) -> Option<ParsedLineTarget<'_>> {
    let (path, fragment) = text.rsplit_once('#')?;
    let line = parse_line_hash_fragment(fragment)?;
    Some(ParsedLineTarget {
        path,
        line,
        mark: Some('#'),
    })
}

fn parse_line_hash_fragment(fragment: &str) -> Option<u64> {
    let rest = fragment
        .strip_prefix('L')
        .or_else(|| fragment.strip_prefix('l'))?;
    let line_end = rest
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(rest.len());
    if line_end == 0 {
        return None;
    }
    let line_digits = &rest[..line_end];
    let mut tail = &rest[line_end..];
    if let Some(after_column) = strip_c_marker(tail) {
        let digits = leading_digits_len(after_column);
        if digits == 0 {
            return None;
        }
        tail = &after_column[digits..];
    }
    if let Some(dash_len) = range_dash_len(tail) {
        let after_dash = tail[dash_len..]
            .strip_prefix('L')
            .or_else(|| tail[dash_len..].strip_prefix('l'))
            .unwrap_or(&tail[dash_len..]);
        let digits = leading_digits_len(after_dash);
        if digits == 0 {
            return None;
        }
        tail = &after_dash[digits..];
        if let Some(after_column) = strip_c_marker(tail) {
            let digits = leading_digits_len(after_column);
            if digits == 0 {
                return None;
            }
            tail = &after_column[digits..];
        }
    }
    if !tail.is_empty() {
        return None;
    }
    parse_positive_position(line_digits)
}

fn parse_range_location(text: &str) -> Option<ParsedLineTarget<'_>> {
    for (index, _) in text.match_indices(':') {
        if index > 0 && text.as_bytes()[index - 1] == b'\\' {
            continue;
        }
        let path = &text[..index];
        if path.ends_with('\\') {
            continue;
        }
        if let Some(line) = parse_colon_range(&text[index + 1..]) {
            return Some(ParsedLineTarget {
                path,
                line,
                mark: Some(':'),
            });
        }
    }
    None
}

/// The byte length of a range separator: an ASCII hyphen or the en dash agents
/// print in `path:42–64`.
fn range_dash_len(text: &str) -> Option<usize> {
    match text.chars().next()? {
        '-' => Some(1),
        '\u{2013}' => Some('\u{2013}'.len_utf8()),
        _ => None,
    }
}

fn split_range_dash(text: &str) -> Option<(&str, &str)> {
    let index = text.find(['-', '\u{2013}'])?;
    let dash_len = range_dash_len(&text[index..])?;
    Some((&text[..index], &text[index + dash_len..]))
}

fn parse_colon_range(suffix: &str) -> Option<u64> {
    let (start, end) = split_range_dash(suffix)?;
    let (line_digits, column_digits) = match start.split_once(':') {
        Some((line, column)) => (line, Some(column)),
        None => (start, None),
    };
    if column_digits.is_some_and(|column| !all_ascii_digits(column)) {
        return None;
    }
    let end_ok = match end.split_once(':') {
        Some((line, column)) => all_ascii_digits(line) && all_ascii_digits(column),
        None => all_ascii_digits(end),
    };
    if !end_ok {
        return None;
    }
    parse_positive_position(line_digits)
}

fn parse_plain_location(text: &str) -> Option<ParsedLineTarget<'_>> {
    let (path, tail) = text.rsplit_once(':')?;
    if path.ends_with('\\') {
        return None;
    }
    let tail = tail.trim();
    if !all_ascii_digits(tail) {
        return None;
    }
    if let Some((prefix, line_digits)) = path.rsplit_once(':') {
        let line_digits = line_digits.trim();
        if !prefix.ends_with('\\') && all_ascii_digits(line_digits) {
            // A `path:line:col` shape with a zero line is not a location, even if the
            // column digits would parse. A zero column leaves the line intact.
            let line = parse_positive_position(line_digits)?;
            return Some(ParsedLineTarget {
                path: prefix,
                line,
                mark: None,
            });
        }
    }
    let line = parse_positive_position(tail)?;
    Some(ParsedLineTarget {
        path,
        line,
        mark: None,
    })
}

fn all_ascii_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn leading_digits_len(value: &str) -> usize {
    value
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(value.len())
}

fn strip_c_marker(tail: &str) -> Option<&str> {
    tail.strip_prefix('C').or_else(|| tail.strip_prefix('c'))
}

fn parse_positive_position(digits: &str) -> Option<u64> {
    if !all_ascii_digits(digits) {
        return None;
    }
    let position: u64 = digits.parse().ok()?;
    (position > 0).then_some(position)
}

fn unescape_line_path(path: &str) -> String {
    path.replace("\\:", ":")
}

pub fn split_command_line(input: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut word_started = false;
    for (index, character) in input.char_indices() {
        if escaped {
            current.push(character);
            escaped = false;
            word_started = true;
            continue;
        }
        if character == '\\' && quote != Some('\'') && escapes_next(input, index) {
            escaped = true;
            continue;
        }
        if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            } else {
                current.push(character);
            }
            continue;
        }
        match character {
            '\'' | '"' => {
                quote = Some(character);
                word_started = true;
            }
            character if character.is_whitespace() => {
                if word_started {
                    words.push(std::mem::take(&mut current));
                    word_started = false;
                }
            }
            _ => {
                current.push(character);
                word_started = true;
            }
        }
    }
    if quote.is_some() {
        anyhow::bail!("editor command has an unclosed quote");
    }
    if word_started {
        words.push(current);
    }
    Ok(words)
}

fn list_with_rg(
    root: &Path,
    rg: &Path,
    include_ignored: bool,
    tokens: &[&str],
) -> Result<CandidateSet> {
    let primary = run_rg(root, rg, false, tokens)?;
    if !include_ignored {
        return Ok(primary);
    }
    let ignored = run_rg(root, rg, true, tokens)?;
    Ok(merge_ignored(primary, ignored, tokens))
}

fn merge_ignored(primary: CandidateSet, ignored: CandidateSet, tokens: &[&str]) -> CandidateSet {
    let mut seen = HashSet::new();
    let mut substrings = Vec::new();
    let mut fuzzy = Vec::new();
    for path in primary.items.into_iter().chain(ignored.items) {
        if !seen.insert(path.clone()) {
            continue;
        }
        let lower = path.to_lowercase();
        if tokens.is_empty() || tokens.iter().all(|token| lower.contains(token)) {
            substrings.push(path);
        } else {
            fuzzy.push(path);
        }
    }
    let truncated =
        primary.truncated || ignored.truncated || substrings.len() + fuzzy.len() > MAX_FILES;
    substrings.extend(fuzzy);
    substrings.truncate(MAX_FILES);
    CandidateSet {
        items: substrings,
        truncated,
    }
}

fn run_rg(root: &Path, rg: &Path, ignored_pass: bool, tokens: &[&str]) -> Result<CandidateSet> {
    let mut command = Command::new(rg);
    command.current_dir(root).args([
        "--files",
        "--no-config",
        "--hidden",
        "--null",
        "--path-separator",
        "/",
    ]);
    if ignored_pass {
        command.arg("--no-ignore-vcs");
    }
    for directory in HIDDEN_DIRS {
        command.args(["--glob", &format!("!**/{directory}")]);
    }
    for directory in ROOT_HIDDEN_DIRS {
        command.args(["--glob", &format!("!/{directory}")]);
    }
    command.args(["--glob", "!**/node_modules"]);
    for path in HIDDEN_PATHS {
        command.args(["--glob", &format!("!**/{path}")]);
    }
    command.arg(".");
    let output = command
        .output()
        .with_context(|| format!("cannot run ripgrep at {}", rg.display()))?;
    if output.status.code() == Some(1) {
        return Ok(CandidateSet::default());
    }
    if !output.status.success() {
        anyhow::bail!(
            "ripgrep failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(parse_null_paths(&output.stdout, tokens))
}

fn list_with_git(root: &Path, include_ignored: bool, tokens: &[&str]) -> Result<CandidateSet> {
    let mut command = Command::new("git");
    command.current_dir(root).args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
        "--",
        ".",
    ]);
    let output = command.output().context("cannot run git ls-files")?;
    if !output.status.success() {
        anyhow::bail!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let mut candidates = parse_null_paths(&output.stdout, tokens);
    candidates.items.retain(|path| root.join(path).is_file());
    if include_ignored {
        let mut command = Command::new("git");
        command.current_dir(root).args([
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
            ".",
        ]);
        let output = command.output().context("cannot run git ls-files")?;
        if !output.status.success() {
            anyhow::bail!(
                "git ls-files ignored pass failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let mut ignored = parse_null_paths(&output.stdout, tokens);
        ignored.items.retain(|path| root.join(path).is_file());
        candidates = merge_ignored(candidates, ignored, tokens);
    }
    Ok(candidates)
}

fn parse_null_paths(bytes: &[u8], tokens: &[&str]) -> CandidateSet {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    let mut fuzzy = Vec::new();
    let mut truncated = false;
    for part in bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
    {
        let raw = match std::str::from_utf8(part) {
            Ok(text) => text,
            Err(_) => continue,
        };
        let path = if cfg!(windows) {
            raw.replace('\\', "/")
        } else {
            raw.to_string()
        };
        let path = path.strip_prefix("./").unwrap_or(&path);
        if path.is_empty() || path.starts_with('/') || path.starts_with("../") {
            continue;
        }
        if !should_include_path(path) {
            continue;
        }
        let lower = path.to_lowercase();
        let substring = tokens.iter().all(|token| lower.contains(token));
        let fuzzy_match = !substring
            && !tokens.is_empty()
            && tokens.iter().all(|token| is_subsequence(token, &lower));
        if !substring && !fuzzy_match {
            continue;
        }
        if !seen.insert(path.to_string()) {
            continue;
        }
        if substring {
            if items.len() < MAX_FILES {
                items.push(path.to_string());
            } else {
                truncated = true;
            }
        } else if fuzzy.len() < MAX_FILES {
            fuzzy.push(path.to_string());
        } else {
            truncated = true;
        }
    }
    items.extend(fuzzy);
    if items.len() > MAX_FILES {
        items.truncate(MAX_FILES);
        truncated = true;
    }
    CandidateSet { items, truncated }
}

pub(crate) fn should_include_path(path: &str) -> bool {
    if HIDDEN_PATHS.iter().any(|hidden| {
        path == *hidden
            || path.starts_with(&format!("{hidden}/"))
            || path.ends_with(&format!("/{hidden}"))
            || path.contains(&format!("/{hidden}/"))
    }) {
        return false;
    }
    if ROOT_HIDDEN_DIRS
        .iter()
        .any(|directory| path == *directory || path.starts_with(&format!("{directory}/")))
    {
        return false;
    }
    !path
        .split('/')
        .any(|segment| segment == "node_modules" || HIDDEN_DIRS.contains(&segment))
}

fn matches_lower_path(path: &str, tokens: &[&str]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    tokens.iter().all(|token| path.contains(token))
        || tokens.iter().all(|token| is_subsequence(token, path))
}

fn matches_any(path: &str, tokens: &[&str]) -> bool {
    matches_lower_path(&path.to_lowercase(), tokens)
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut current) = chars.next() else {
        return true;
    };
    for character in haystack.chars() {
        if character == current {
            current = match chars.next() {
                Some(next) => next,
                None => return true,
            };
        }
    }
    false
}

fn subsequence_positions(needle: &str, haystack: &str) -> Option<Vec<usize>> {
    if needle.is_empty() {
        return Some(Vec::new());
    }
    let mut positions = Vec::new();
    let mut chars = needle.chars();
    let mut current = chars.next();
    for (index, character) in haystack.chars().enumerate() {
        if Some(character) == current {
            positions.push(index);
            current = chars.next();
            if current.is_none() {
                return Some(positions);
            }
        }
    }
    None
}

/// Character positions in `path` that match `query`, for picker highlighting.
pub fn match_positions(path: &str, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let tokens = query.split_whitespace().collect::<Vec<_>>();
    if tokens.is_empty() {
        return Vec::new();
    }
    let lower = path.to_lowercase();
    if path.chars().count() != lower.chars().count() {
        return Vec::new();
    }
    let mut positions = Vec::new();
    for token in &tokens {
        if let Some(byte) = lower.rfind(token) {
            let start = lower[..byte].chars().count();
            positions.extend(start..start + token.chars().count());
        } else if let Some(found) = subsequence_positions(token, &lower) {
            positions.extend(found);
        } else {
            return Vec::new();
        }
    }
    positions.sort_unstable();
    positions.dedup();
    positions
}

fn sorted_indices(
    entries: &[String],
    query: &str,
    tokens: &[&str],
    recent: &std::collections::HashMap<String, usize>,
) -> Vec<usize> {
    let mut indices = entries
        .iter()
        .enumerate()
        .filter(|(_, path)| matches_any(path, tokens))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    indices.sort_by_cached_key(|index| {
        (
            rank_key(&entries[*index], query, tokens, recent),
            entries[*index].clone(),
        )
    });
    indices
}

/// Ranked indices for a query, shared by the CLI and the TUI picker.
pub fn ranked_indices(entries: &[String], query: &str) -> Vec<usize> {
    ranked_indices_with_recent(entries, query, &[])
}

/// Ranked indices with recently picked paths breaking ties.
pub fn ranked_indices_with_recent(
    entries: &[String],
    query: &str,
    recent: &[String],
) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let tokens = query.split_whitespace().collect::<Vec<_>>();
    let recent = recent
        .iter()
        .enumerate()
        .map(|(index, path)| (path.to_lowercase(), index))
        .collect::<std::collections::HashMap<_, _>>();
    sorted_indices(entries, &query, &tokens, &recent)
}

/// Directory mentions derived from the file index. Each parent directory is
/// returned once, with a trailing slash, and only when it matches the query.
pub fn directory_candidates(entries: &[String], query: &str, limit: usize) -> Vec<String> {
    let query = query.trim().to_lowercase();
    let match_query = query.trim_end_matches('/');
    if match_query.is_empty() {
        return Vec::new();
    }
    let mut directories = std::collections::BTreeSet::new();
    for entry in entries {
        let mut path = entry.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            directories.insert(format!("{parent}/"));
            path = parent;
        }
    }
    let mut matches = directories
        .into_iter()
        .filter_map(|directory| {
            let trimmed = directory.trim_end_matches('/').to_lowercase();
            let name = trimmed.rsplit('/').next().unwrap_or(&trimmed);
            let score = if name == match_query {
                0
            } else if name.starts_with(match_query) {
                1
            } else if trimmed.starts_with(match_query) {
                2
            } else if trimmed.contains(match_query) {
                3
            } else {
                return None;
            };
            Some((score, directory.chars().count(), directory))
        })
        .collect::<Vec<_>>();
    matches.sort();
    matches
        .into_iter()
        .take(limit)
        .map(|(_, _, directory)| directory)
        .collect()
}

#[cfg(test)]
fn rank_candidates(candidates: Vec<String>, query: Option<&str>) -> Vec<String> {
    rank_candidates_with_recent(candidates, query, &std::collections::HashMap::new())
}

fn rank_candidates_with_recent(
    candidates: Vec<String>,
    query: Option<&str>,
    recent: &std::collections::HashMap<String, usize>,
) -> Vec<String> {
    let query = query.map(str::trim).unwrap_or("").to_lowercase();
    let tokens = query.split_whitespace().collect::<Vec<_>>();
    let indices = sorted_indices(&candidates, &query, &tokens, recent);
    let mut slots = candidates.into_iter().map(Some).collect::<Vec<_>>();
    indices
        .into_iter()
        .filter_map(|index| slots[index].take())
        .collect()
}

fn path_ends_at_segment(path: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let Some(start) = path.len().checked_sub(query.len()) else {
        return false;
    };
    (start == 0 || path.as_bytes()[start - 1] == b'/') && path.ends_with(query)
}

/// True when the loaded inventory already holds an exact filename or path-suffix match.
pub fn has_exact_path_match(entries: &[String], query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    entries.iter().any(|path| {
        let lower = path.to_lowercase();
        lower.rsplit('/').next().is_some_and(|name| name == query)
            || path_ends_at_segment(&lower, &query)
    })
}

/// True when a path satisfies the same substring or subsequence terms as ranking.
pub fn path_matches_query(path: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let tokens = query.split_whitespace().collect::<Vec<_>>();
    matches_any(path, &tokens)
}

fn rank_key(
    path: &str,
    query: &str,
    tokens: &[&str],
    recent: &std::collections::HashMap<String, usize>,
) -> (u8, usize, usize, String) {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let path = path.to_lowercase();
    let score = if query.is_empty() {
        3
    } else if name == query {
        0
    } else if path == query || path_ends_at_segment(&path, query) {
        1
    } else if name.starts_with(query) {
        2
    } else if tokens.iter().all(|token| name.contains(token)) {
        3
    } else if tokens.iter().all(|token| path.contains(token))
        && tokens
            .iter()
            .any(|token| path_ends_at_segment(&path, token))
    {
        4
    } else if tokens.iter().all(|token| path.contains(token)) {
        5
    } else if tokens.iter().all(|token| is_subsequence(token, &name)) {
        6
    } else if tokens.iter().all(|token| is_subsequence(token, &path)) {
        7
    } else {
        8
    };
    let recency = recent.get(&path).copied().unwrap_or(usize::MAX);
    let length = if score >= 6 { path.chars().count() } else { 0 };
    (score, recency, length, path)
}

fn escapes_next(input: &str, index: usize) -> bool {
    let mut following = input[index + 1..].chars();
    match following.next() {
        None => false,
        Some(character) => character == '\'' || character == '"' || character.is_whitespace(),
    }
}

#[cfg(not(windows))]
fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_./:=@%+,".contains(character))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(windows)]
fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || "-_./:=@%+,\\:".contains(character)
        })
    {
        return value.to_string();
    }
    format!("\"{}\"", value.replace('"', "\\\""))
}

/// Largest file the extension may write through `file-write` or `file-create`.
pub const MAX_FILE_WRITE_BYTES: usize = 1024 * 1024;
/// Largest file whose full content is hashed for edit and delete revisions.
const MAX_FILE_HASH_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEditError {
    /// The request cannot be applied as written (path, size, binary).
    Invalid(String),
    /// The target file or folder is missing.
    NotFound(String),
    /// The file exists (create) or changed on disk (write or delete).
    Conflict(String),
    /// The filesystem failed while applying the change.
    Io(String),
}

impl FileEditError {
    pub fn code(&self) -> &'static str {
        match self {
            FileEditError::Invalid(_) => "malformed_line",
            FileEditError::NotFound(_) => "not_found",
            FileEditError::Conflict(_) => "conflict",
            FileEditError::Io(_) => "internal",
        }
    }
}

impl std::fmt::Display for FileEditError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileEditError::Invalid(message)
            | FileEditError::NotFound(message)
            | FileEditError::Conflict(message)
            | FileEditError::Io(message) => formatter.write_str(message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMutation {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Hashes the full file when it is small enough to edit or delete here. A
/// larger file returns None so the preview stays read-only.
pub fn file_sha256(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_FILE_HASH_BYTES {
        return None;
    }
    let mut reader = file.take(MAX_FILE_HASH_BYTES + 1);
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > MAX_FILE_HASH_BYTES {
            return None;
        }
        hasher.update(&buffer[..read]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

fn safe_relative_path(path: &str) -> std::result::Result<PathBuf, FileEditError> {
    if path.is_empty() || path.len() > 4096 || path.contains('\0') {
        return Err(FileEditError::Invalid(
            "file path must be a non-empty relative path".into(),
        ));
    }
    if path.ends_with('/') || path.ends_with('\\') {
        return Err(FileEditError::Invalid("file path must name a file".into()));
    }
    let raw = Path::new(path);
    if raw.is_absolute() {
        return Err(FileEditError::Invalid(
            "file path must be relative to the project".into(),
        ));
    }
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(part) => {
                let Some(part) = part.to_str() else {
                    return Err(FileEditError::Invalid(
                        "file path must be valid text".into(),
                    ));
                };
                if part == ".git" || part == ".hg" || part == ".svn" {
                    return Err(FileEditError::Invalid(format!(
                        "refusing to change repository metadata: {path}"
                    )));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            _ => {
                return Err(FileEditError::Invalid(format!(
                    "file path must stay inside the project: {path}"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(FileEditError::Invalid("file path must name a file".into()));
    }
    Ok(clean)
}

/// Resolves the parent folder inside the project and joins the new file name.
/// A symlinked parent that escapes the project is refused.
fn resolve_parent(
    root: &Path,
    relative: &Path,
) -> std::result::Result<(PathBuf, String), FileEditError> {
    let root = std::fs::canonicalize(root).map_err(|error| {
        FileEditError::Io(format!("cannot resolve the project folder: {error}"))
    })?;
    let name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| FileEditError::Invalid("file path must name a file".into()))?;
    let joined = root.join(relative);
    let parent_raw = joined.parent().unwrap_or(&root);
    let parent_label = relative
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.display().to_string())
        .unwrap_or_else(|| ".".into());
    let parent = std::fs::canonicalize(parent_raw)
        .map_err(|_| FileEditError::NotFound(format!("folder does not exist: {parent_label}")))?;
    if !parent.is_dir() {
        return Err(FileEditError::NotFound(format!(
            "folder does not exist: {parent_label}"
        )));
    }
    if !parent.starts_with(&root) {
        return Err(FileEditError::Invalid(
            "file path must stay inside the project".into(),
        ));
    }
    Ok((parent.join(&name), name))
}

fn resolve_existing_file(
    root: &Path,
    path: &str,
) -> std::result::Result<(PathBuf, std::fs::Metadata), FileEditError> {
    let relative = safe_relative_path(path)?;
    let (target, _name) = resolve_parent(root, &relative)?;
    let metadata = std::fs::symlink_metadata(&target)
        .map_err(|_| FileEditError::NotFound(format!("file does not exist: {path}")))?;
    if metadata.file_type().is_symlink() {
        return Err(FileEditError::Invalid(format!(
            "refusing to change a symlink: {path}"
        )));
    }
    if !metadata.is_file() {
        return Err(FileEditError::Invalid(format!("not a file: {path}")));
    }
    Ok((target, metadata))
}

fn validate_edit_text(text: &str) -> std::result::Result<(), FileEditError> {
    if text.len() > MAX_FILE_WRITE_BYTES {
        return Err(FileEditError::Invalid(format!(
            "this file is larger than the {} KiB editing limit",
            MAX_FILE_WRITE_BYTES / 1024
        )));
    }
    if text.contains('\0') {
        return Err(FileEditError::Invalid(
            "binary files cannot be edited here".into(),
        ));
    }
    Ok(())
}

fn normalize_sha(value: &str) -> std::result::Result<String, FileEditError> {
    let trimmed = value.trim();
    if trimmed.len() != 64
        || !trimmed
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    {
        return Err(FileEditError::Invalid(
            "expected_sha256 must be the file's SHA-256".into(),
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn write_file_atomic(
    target: &Path,
    bytes: &[u8],
    metadata: &std::fs::Metadata,
) -> std::io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temp = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut handle = options.open(&temp)?;
        handle.write_all(bytes)?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&temp, target)?;
        #[cfg(unix)]
        {
            let _ = std::fs::set_permissions(target, metadata.permissions());
            let _ = std::fs::File::open(parent).and_then(|directory| directory.sync_all());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Replaces an existing project file with `text` when the file on disk still
/// has `expected_sha256`, then returns the new revision.
pub fn write_project_file(
    root: &Path,
    path: &str,
    text: &str,
    expected_sha256: &str,
) -> std::result::Result<FileMutation, FileEditError> {
    validate_edit_text(text)?;
    let expected = normalize_sha(expected_sha256)?;
    let (target, metadata) = resolve_existing_file(root, path)?;
    if metadata.len() > MAX_FILE_WRITE_BYTES as u64 {
        return Err(FileEditError::Invalid(format!(
            "this file is larger than the {} KiB editing limit",
            MAX_FILE_WRITE_BYTES / 1024
        )));
    }
    let current = std::fs::read(&target)
        .map_err(|error| FileEditError::Io(format!("cannot read {path}: {error}")))?;
    if sha256_hex(&current) != expected {
        return Err(FileEditError::Conflict(
            "this file changed on disk since it was opened".into(),
        ));
    }
    write_file_atomic(&target, text.as_bytes(), &metadata)
        .map_err(|error| FileEditError::Io(format!("cannot save {path}: {error}")))?;
    Ok(FileMutation {
        path: path.to_string(),
        sha256: sha256_hex(text.as_bytes()),
        bytes: text.len(),
    })
}

/// Creates a new project file and refuses to overwrite an existing path.
pub fn create_project_file(
    root: &Path,
    path: &str,
    text: &str,
) -> std::result::Result<FileMutation, FileEditError> {
    validate_edit_text(text)?;
    let relative = safe_relative_path(path)?;
    let (target, _name) = resolve_parent(root, &relative)?;
    match std::fs::symlink_metadata(&target) {
        Ok(_) => {
            return Err(FileEditError::Conflict(format!(
                "a file already exists at {path}"
            )))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(FileEditError::Io(format!("cannot inspect {path}: {error}"))),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let mut handle = options.open(&target).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            FileEditError::Conflict(format!("a file already exists at {path}"))
        } else {
            FileEditError::Io(format!("cannot create {path}: {error}"))
        }
    })?;
    if let Err(error) = handle
        .write_all(text.as_bytes())
        .and_then(|_| handle.sync_all())
    {
        let _ = std::fs::remove_file(&target);
        return Err(FileEditError::Io(format!("cannot write {path}: {error}")));
    }
    Ok(FileMutation {
        path: path.to_string(),
        sha256: sha256_hex(text.as_bytes()),
        bytes: text.len(),
    })
}

/// Deletes an existing project file when its content still matches
/// `expected_sha256`.
pub fn delete_project_file(
    root: &Path,
    path: &str,
    expected_sha256: &str,
) -> std::result::Result<FileMutation, FileEditError> {
    let expected = normalize_sha(expected_sha256)?;
    let (target, _metadata) = resolve_existing_file(root, path)?;
    let sha256 = file_sha256(&target)
        .ok_or_else(|| FileEditError::Invalid("this file is too large to change here".into()))?;
    if sha256 != expected {
        return Err(FileEditError::Conflict(
            "this file changed on disk since it was opened".into(),
        ));
    }
    let bytes = std::fs::metadata(&target)
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    std::fs::remove_file(&target)
        .map_err(|error| FileEditError::Io(format!("cannot delete {path}: {error}")))?;
    Ok(FileMutation {
        path: path.to_string(),
        sha256,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_candidates_list_unique_parents_with_trailing_slashes() {
        let entries = vec![
            "src/lib.rs".to_string(),
            "src/tui/mod.rs".to_string(),
            "src/tui/viewport.rs".to_string(),
            "README.md".to_string(),
        ];
        assert_eq!(
            directory_candidates(&entries, "src", 4),
            vec!["src/".to_string(), "src/tui/".to_string(),]
        );
        assert_eq!(
            directory_candidates(&entries, "tui", 4),
            vec!["src/tui/".to_string()]
        );
        assert!(directory_candidates(&entries, "", 4).is_empty());
        assert!(directory_candidates(&entries, "missing", 4).is_empty());
        assert_eq!(
            directory_candidates(&entries, "src/", 4),
            vec!["src/".to_string(), "src/tui/".to_string(),]
        );
    }

    #[test]
    fn ranking_filters_tokens_and_prefers_file_names() {
        let candidates = vec![
            "src/other.rs".to_string(),
            "docs/parser.md".to_string(),
            "src/parser/mod.rs".to_string(),
        ];
        let ranked = rank_candidates(candidates, Some("parser"));
        assert_eq!(ranked, vec!["docs/parser.md", "src/parser/mod.rs"]);

        let candidates = vec![
            "aaa/parser/notes.md".to_string(),
            "zzz_parser.md".to_string(),
        ];
        let ranked = rank_candidates(candidates, Some("parser md"));
        assert_eq!(ranked, vec!["zzz_parser.md", "aaa/parser/notes.md"]);
        let single = vec!["src/parser/mod.rs".to_string()];
        assert_eq!(ranked_indices(&single, "PARSER rs"), vec![0]);
        assert_eq!(ranked_indices(&single, "prsr"), vec![0]);

        let entries = vec![
            "aaa/parser/notes.md".to_string(),
            "zzz_parser.md".to_string(),
        ];
        let indices = ranked_indices(&entries, "parser md");
        assert_eq!(indices, vec![1, 0]);
    }

    #[test]
    fn subsequence_queries_match_in_order() {
        let ranked = rank_candidates(
            vec!["src/parser/mod.rs".to_string(), "src/other.rs".to_string()],
            Some("pmod"),
        );
        assert_eq!(ranked, vec!["src/parser/mod.rs"]);
        let out_of_order = rank_candidates(vec!["src/parser/mod.rs".to_string()], Some("dopm"));
        assert!(out_of_order.is_empty());

        let ranked = rank_candidates(
            vec!["zzz/parser/mod.rs".to_string(), "pm_o_d.rs".to_string()],
            Some("pmod"),
        );
        assert_eq!(ranked, vec!["pm_o_d.rs", "zzz/parser/mod.rs"]);

        assert_eq!(
            match_positions("src/parser/mod.rs", "pmod"),
            vec![4, 11, 12, 13]
        );
        assert_eq!(
            match_positions("src/parser/mod.rs", "parser"),
            vec![4, 5, 6, 7, 8, 9]
        );
        assert!(match_positions("src/parser/mod.rs", "zzz").is_empty());
        assert_eq!(match_positions("mod/x/mod.rs", "mod"), vec![6, 7, 8]);
        assert!(match_positions("İ.rs", "rs").is_empty());

        assert_eq!(
            ranked_indices(&["src/parser/mod.rs".to_string()], "pmod rs"),
            vec![0]
        );
        assert_eq!(
            ranked_indices(&["src/parser/mod.rs".to_string()], "rs pmod"),
            vec![0]
        );
        assert!(ranked_indices(&["src/parser/mod.rs".to_string()], "pmod rz").is_empty());
        assert_eq!(
            match_positions("src/parser/mod.rs", "pmod rs"),
            vec![4, 11, 12, 13, 15, 16]
        );
        assert_eq!(
            match_positions("src/parser/mod.rs", "rs pmod"),
            vec![4, 11, 12, 13, 15, 16]
        );
        let ranked = rank_candidates(
            vec!["src/parser/mod.rs".to_string(), "pm_o_d.rs".to_string()],
            Some("pmod rs"),
        );
        assert_eq!(ranked, vec!["pm_o_d.rs", "src/parser/mod.rs"]);
        let ranked = rank_candidates(
            vec!["pm_o_d.rs".to_string(), "src/pmod_rs/notes.txt".to_string()],
            Some("pmod rs"),
        );
        assert_eq!(ranked, vec!["src/pmod_rs/notes.txt", "pm_o_d.rs"]);
        let ranked = rank_candidates(
            vec!["notes/daily.rs".to_string(), "daily notes.md".to_string()],
            Some("daily notes"),
        );
        assert_eq!(ranked, vec!["daily notes.md", "notes/daily.rs"]);
        assert_eq!(
            ranked_indices(&["src/parser/mod.rs".to_string()], "PMOD"),
            vec![0]
        );
        let ranked = rank_candidates(
            vec!["pm_o_d.rs".to_string(), "pmod.rs".to_string()],
            Some("pmod"),
        );
        assert_eq!(ranked, vec!["pmod.rs", "pm_o_d.rs"]);
    }

    #[test]
    fn exact_path_suffix_and_path_end_outrank_longer_names() {
        let ranked = rank_candidates(
            vec![
                "aaa/default.ini.example".to_string(),
                "zzz/default.ini".to_string(),
            ],
            Some("default.ini"),
        );
        assert_eq!(ranked, vec!["zzz/default.ini", "aaa/default.ini.example"]);

        let entries = vec![
            "aaa/config/default.ini.example".to_string(),
            "zzz/config/default.ini".to_string(),
        ];
        assert_eq!(
            rank_candidates(entries.clone(), Some("config/default.ini")),
            vec!["zzz/config/default.ini", "aaa/config/default.ini.example"]
        );
        assert_eq!(
            rank_candidates(entries.clone(), Some("config default.ini")),
            vec!["zzz/config/default.ini", "aaa/config/default.ini.example"]
        );
        assert!(has_exact_path_match(&entries, "default.ini"));
        assert!(has_exact_path_match(&entries, "config/default.ini"));
        assert!(!has_exact_path_match(&entries, "missing.ini"));
        assert!(has_exact_path_match(&entries, ""));
    }

    #[test]
    fn substring_matches_survive_a_fuzzy_cap() {
        let mut bytes = Vec::new();
        for index in 0..(MAX_FILES + 1) {
            bytes.extend_from_slice(format!("vendor/p_m_o_d_{index}.lock\0").as_bytes());
        }
        bytes.extend_from_slice(b"src/pmod.rs\0");
        let candidates = parse_null_paths(&bytes, &["pmod"]);
        assert!(candidates.truncated);
        assert_eq!(
            candidates.items.first().map(String::as_str),
            Some("src/pmod.rs")
        );
        assert!(candidates.items.len() <= MAX_FILES);

        let mut bytes = Vec::new();
        for index in 0..(MAX_FILES + 1) {
            bytes.extend_from_slice(format!("vendor/p_m_o_d_r_s_{index}.lock\0").as_bytes());
        }
        bytes.extend_from_slice(b"src/pmod.rs\0");
        let candidates = parse_null_paths(&bytes, &["pmod", "rs"]);
        assert!(candidates.truncated);
        assert_eq!(
            candidates.items.first().map(String::as_str),
            Some("src/pmod.rs")
        );
        assert!(candidates.items.len() <= MAX_FILES);

        let mut primary_items = (0..(MAX_FILES - 1))
            .map(|index| format!("src/pmod_rs_{index}.rs"))
            .collect::<Vec<_>>();
        primary_items.push("vendor/p_m_o_d_r_s.lock".to_string());
        let primary = CandidateSet {
            items: primary_items,
            truncated: false,
        };
        let ignored = CandidateSet {
            items: vec!["src/ignored_pmod_rs.rs".into()],
            truncated: false,
        };
        let merged = merge_ignored(primary, ignored, &["pmod", "rs"]);
        assert!(merged.truncated);
        assert!(merged.items.contains(&"src/ignored_pmod_rs.rs".to_string()));
        assert!(!merged
            .items
            .contains(&"vendor/p_m_o_d_r_s.lock".to_string()));
        assert_eq!(merged.items.len(), MAX_FILES);
    }

    #[test]
    fn invalid_utf8_paths_are_skipped() {
        let candidates = parse_null_paths(b"ok.txt\0bad\xFF.txt\0", &[]);
        assert_eq!(candidates.items, vec!["ok.txt"]);
    }

    #[test]
    fn recent_paths_break_ties_without_beating_match_quality() {
        let recent = ["src/main.rs".to_string()];
        let recent_map = recent
            .iter()
            .enumerate()
            .map(|(index, path)| (path.to_lowercase(), index))
            .collect::<std::collections::HashMap<_, _>>();
        let ranked = rank_candidates_with_recent(
            vec!["README.md".to_string(), "src/main.rs".to_string()],
            None,
            &recent_map,
        );
        assert_eq!(ranked, vec!["src/main.rs", "README.md"]);

        let recent = ["src/notes_readme.rs".to_string()];
        let recent_map = recent
            .iter()
            .enumerate()
            .map(|(index, path)| (path.to_lowercase(), index))
            .collect::<std::collections::HashMap<_, _>>();
        let ranked = rank_candidates_with_recent(
            vec!["src/notes_readme.rs".to_string(), "README.md".to_string()],
            Some("readme"),
            &recent_map,
        );
        assert_eq!(ranked, vec!["README.md", "src/notes_readme.rs"]);

        let recent = ["src/Main.rs".to_string()];
        let recent_map = recent
            .iter()
            .enumerate()
            .map(|(index, path)| (path.to_lowercase(), index))
            .collect::<std::collections::HashMap<_, _>>();
        let ranked = rank_candidates_with_recent(
            vec!["README.md".to_string(), "src/main.rs".to_string()],
            None,
            &recent_map,
        );
        assert_eq!(ranked, vec!["src/main.rs", "README.md"]);

        let recent = ["p/m/o/d/long_name_extra.rs".to_string()];
        let recent_map = recent
            .iter()
            .enumerate()
            .map(|(index, path)| (path.to_lowercase(), index))
            .collect::<std::collections::HashMap<_, _>>();
        let ranked = rank_candidates_with_recent(
            vec![
                "p/m/o/d/short.rs".to_string(),
                "p/m/o/d/long_name_extra.rs".to_string(),
            ],
            Some("pmod"),
            &recent_map,
        );
        assert_eq!(
            ranked,
            vec!["p/m/o/d/long_name_extra.rs", "p/m/o/d/short.rs"]
        );
    }

    #[test]
    fn ignored_paths_rank_with_nonignored_paths() {
        let primary = CandidateSet {
            items: vec!["src/main.rs".into()],
            truncated: false,
        };
        let ignored = CandidateSet {
            items: vec![".env".into(), "src/main.rs".into()],
            truncated: false,
        };
        let merged = merge_ignored(primary, ignored, &[]);
        assert_eq!(merged.items, vec!["src/main.rs", ".env"]);
        let ranked = rank_candidates(merged.items, None);
        assert_eq!(ranked, vec![".env", "src/main.rs"]);
    }

    #[test]
    fn editor_commands_support_quoted_programs_and_paths() {
        let command = split_command_line("code --wait --user-data-dir='/tmp/a b'").unwrap();
        assert_eq!(command, vec!["code", "--wait", "--user-data-dir=/tmp/a b"]);
        let windows = split_command_line("\"C:\\Program Files\\Code\\code.exe\" --wait").unwrap();
        assert_eq!(windows, vec!["C:\\Program Files\\Code\\code.exe", "--wait"]);
        let empty = split_command_line("emacsclient -a \"\"").unwrap();
        assert_eq!(empty, vec!["emacsclient", "-a", ""]);
        let unc = split_command_line("\"\\\\server\\share\\code.exe\"").unwrap();
        assert_eq!(unc, vec!["\\\\server\\share\\code.exe"]);
        let open = build_open_command("vim -f", Path::new("/tmp/it's here.rs")).unwrap();
        assert_eq!(open.program, "vim");
        assert_eq!(open.args, vec!["-f", "/tmp/it's here.rs"]);
        assert_eq!(open.shell_line(), "vim -f '/tmp/it'\\''s here.rs'");
    }

    #[test]
    fn open_commands_apply_editor_specific_line_syntax() {
        let path = Path::new("/tmp/file.rs");
        let code = build_open_command_at_line("code --wait", path, Some(12)).unwrap();
        assert_eq!(code.program, "code");
        assert_eq!(code.args, vec!["--wait", "--goto", "/tmp/file.rs:12"]);

        let vim = build_open_command_at_line("vim -f", path, Some(12)).unwrap();
        assert_eq!(vim.args, vec!["-f", "+12", "/tmp/file.rs"]);

        let emacs = build_open_command_at_line("emacsclient -a \"\"", path, Some(7)).unwrap();
        assert_eq!(emacs.args, vec!["-a", "", "+7", "/tmp/file.rs"]);

        let nano = build_open_command_at_line("nano", path, Some(9)).unwrap();
        assert_eq!(nano.args, vec!["+9", "/tmp/file.rs"]);

        let helix = build_open_command_at_line("hx --vsplit", path, Some(3)).unwrap();
        assert_eq!(helix.args, vec!["--vsplit", "/tmp/file.rs:3"]);

        let unknown = build_open_command_at_line("my-editor --flag", path, Some(4)).unwrap();
        assert_eq!(unknown.args, vec!["--flag", "/tmp/file.rs:4"]);

        for editor in ["code-insiders", "codium", "cursor", "windsurf"] {
            let command = build_open_command_at_line(editor, path, Some(5)).unwrap();
            assert_eq!(command.args, vec!["--goto", "/tmp/file.rs:5"]);
        }

        let unscoped = build_open_command_at_line("code --wait", path, None).unwrap();
        assert_eq!(unscoped.args, vec!["--wait", "/tmp/file.rs"]);
        assert_eq!(
            editor_program_name("C:\\Program Files\\Code\\code.exe"),
            "code"
        );
        assert_eq!(editor_program_name("code.cmd"), "code");
        assert_eq!(editor_program_name("Code.BAT"), "code");
    }

    #[test]
    fn split_line_targets_are_shared_by_the_cli_and_picker() {
        assert_eq!(split_line_target("parser:42").1, Some(42));
        assert_eq!(split_line_target("parser:42").0, "parser");
        assert_eq!(split_line_target("app\\:12"), ("app:12".into(), None));
        assert_eq!(split_line_target("parser:0"), ("parser:0".into(), None));
    }

    #[test]
    fn compiler_locations_keep_their_line_past_a_trailing_colon() {
        assert_eq!(
            split_line_target("src/app.py:12:"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("main.go:12:5:"),
            ("main.go".into(), Some(12))
        );
        assert_eq!(
            split_line_target("main.go:12:5"),
            ("main.go".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:12: error"),
            ("src/app.py:12: error".into(), None)
        );
        assert_eq!(
            split_line_target("src/app.py::"),
            ("src/app.py::".into(), None)
        );
        assert_eq!(split_line_target("app\\:12:5:"), ("app:12".into(), Some(5)));
    }

    #[test]
    fn tool_location_shapes_split_like_quick_open() {
        assert_eq!(
            split_line_target("src/app.ts(3,5)"),
            ("src/app.ts".into(), Some(3))
        );
        assert_eq!(
            split_line_target("src/app.ts(3,5):"),
            ("src/app.ts".into(), Some(3))
        );
        assert_eq!(
            split_line_target("src/app.ts(0,5)"),
            ("src/app.ts(0,5)".into(), None)
        );
        assert_eq!(
            split_line_target("src/app.py#L12"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py#L10-L20"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py#L10C5"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py#L10C5-L20C2"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py#l10c5-l20c2:"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py#L10-20"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py#L0"),
            ("src/app.py#L0".into(), None)
        );
        assert_eq!(
            split_line_target("src/app.py#L12.md"),
            ("src/app.py#L12.md".into(), None)
        );
        assert_eq!(
            split_line_target("src/app.py:12-20"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:12-20:"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:12:5-18:10"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:12:5-18:10:"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:0-20"),
            ("src/app.py:0-20".into(), None)
        );
        assert_eq!(
            split_line_target("src/app.py#L10\u{2013}L20"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py#L10C5\u{2013}L20C2"),
            ("src/app.py".into(), Some(10))
        );
        assert_eq!(
            split_line_target("src/app.py:12\u{2013}20"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:12:5\u{2013}18:10"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py:12\u{2013}20:"),
            ("src/app.py".into(), Some(12))
        );
        assert_eq!(
            split_line_target("src/app.py#L12\u{2013}L20.md"),
            ("src/app.py#L12\u{2013}L20.md".into(), None)
        );
        assert_eq!(
            split_line_target("src/app.py:0\u{2013}20"),
            ("src/app.py:0\u{2013}20".into(), None)
        );
        assert_eq!(split_line_target("mod.py:1:0"), ("mod.py".into(), Some(1)));
        assert_eq!(split_line_target("mod.py(1,0)"), ("mod.py".into(), Some(1)));
        assert_eq!(split_line_target("a#L12"), ("a".into(), Some(12)));
        assert_eq!(split_line_target("a(3,5)"), ("a".into(), Some(3)));
        assert_eq!(split_line_target("C:12"), ("C:12".into(), None));
        assert_eq!(split_line_target("C:12:5"), ("C:12:5".into(), None));
        assert_eq!(split_line_target("C:12-20"), ("C:12-20".into(), None));
        assert_eq!(
            split_line_target("src/app.py::12"),
            ("src/app.py::12".into(), None)
        );
        assert_eq!(
            split_line_target("notes\\:12#L3"),
            ("notes:12".into(), Some(3))
        );
        assert_eq!(
            split_line_target("notes\\::12"),
            ("notes:".into(), Some(12))
        );
        assert_eq!(
            split_line_target("notes\\:12-30"),
            ("notes:12-30".into(), None)
        );
    }

    #[test]
    fn listed_files_keep_location_shaped_names() {
        let entries = vec![
            "notes#L12".to_string(),
            "foo(3,5).md".to_string(),
            "notes.txt".to_string(),
            "src/foo.rs".to_string(),
        ];
        assert_eq!(
            prefer_listed_line_target("notes#L12", &entries),
            ("notes#L12".to_string(), None)
        );
        assert_eq!(
            prefer_listed_line_target("foo(3,5)", &entries),
            ("foo(3,5)".to_string(), None)
        );
        assert_eq!(
            prefer_listed_line_target("notes:12", &["notes:12".to_string(), "notes".to_string()]),
            ("notes:12".to_string(), None)
        );
        assert_eq!(
            prefer_listed_line_target("notes\\:12#L3", &["notes:12#L3".to_string()]),
            ("notes:12#L3".to_string(), None)
        );
        assert_eq!(
            prefer_listed_line_target("notes#L12", &["notes.txt".to_string()]),
            ("notes".to_string(), Some(12))
        );
        assert_eq!(
            prefer_listed_line_target("notes:12", &["notes.txt".to_string()]),
            ("notes".to_string(), Some(12))
        );
        assert_eq!(
            prefer_listed_line_target("src/foo.rs:7", &entries),
            ("src/foo.rs".to_string(), Some(7))
        );
        assert_eq!(
            prefer_listed_line_target("notes", &entries),
            ("notes".to_string(), None)
        );
    }

    #[test]
    fn visual_wins_over_editor_and_blank_values_are_ignored() {
        assert_eq!(
            editor_from_values(Some("code --wait"), Some("vim")),
            Some("code --wait".into())
        );
        assert_eq!(
            editor_from_values(Some("  "), Some("vim")),
            Some("vim".into())
        );
        assert_eq!(editor_from_values(None, None), None);
    }

    #[test]
    fn cache_paths_are_excluded_and_user_dotfiles_survive() {
        assert!(!should_include_path(".git/config"));
        assert!(!should_include_path("node_modules/pkg/index.js"));
        assert!(!should_include_path(".next/cache/data"));
        assert!(!should_include_path("target/debug/baton"));
        assert!(!should_include_path(
            ".venv/lib/python3.12/site-packages/mod.py"
        ));
        assert!(should_include_path("src/target/mod.rs"));
        assert!(should_include_path(".github/workflows/ci.yml"));
        assert!(should_include_path(".vscode/settings.json"));
        assert!(should_include_path(".idea/modules.xml"));
        assert!(should_include_path(".husky/pre-commit"));
        assert!(should_include_path(".env.example"));
    }

    #[test]
    fn query_matches_survive_past_the_cap_of_unmatched_candidates() {
        let mut bytes = Vec::new();
        for index in 0..(MAX_FILES + 1) {
            bytes.extend_from_slice(format!("vendor/dependency{index}.lock\0").as_bytes());
        }
        bytes.extend_from_slice(b"src/needle.rs\0");
        let candidates = parse_null_paths(&bytes, &["needle"]);
        assert_eq!(candidates.items.len(), 1);
        assert_eq!(candidates.items[0], "src/needle.rs");
        assert!(!candidates.truncated);
    }

    #[test]
    fn truncated_flag_tracks_matching_candidates_beyond_the_cap() {
        let mut bytes = Vec::new();
        for index in 0..(MAX_FILES + 1) {
            bytes.extend_from_slice(format!("src/needle{index}.rs\0").as_bytes());
        }
        let candidates = parse_null_paths(&bytes, &["needle"]);
        assert_eq!(candidates.items.len(), MAX_FILES);
        assert!(candidates.truncated);
    }

    #[test]
    fn merged_passes_deduplicate_and_share_one_inventory_cap() {
        let primary = CandidateSet {
            items: (0..MAX_FILES)
                .map(|index| format!("src/a{index}.rs"))
                .collect(),
            truncated: false,
        };
        let ignored = CandidateSet {
            items: vec![
                "src/a0.rs".into(),
                "notes.log".into(),
                "tmp/cache.log".into(),
            ],
            truncated: false,
        };
        let merged = merge_ignored(primary, ignored, &[]);
        assert_eq!(merged.items.len(), MAX_FILES);
        assert!(merged.truncated);
        assert!(merged.items.iter().all(|path| !path.ends_with(".log")));
    }

    #[test]
    fn merged_passes_keep_extra_rows_below_the_cap() {
        let primary = CandidateSet {
            items: vec!["a.rs".into()],
            truncated: false,
        };
        let ignored = CandidateSet {
            items: vec!["a.rs".into(), "b.log".into()],
            truncated: false,
        };
        let merged = merge_ignored(primary, ignored, &[]);
        assert_eq!(merged.items, vec!["a.rs", "b.log"]);
        assert!(!merged.truncated);
    }

    #[test]
    fn ignored_substring_can_take_a_cap_slot_from_a_primary_fuzzy_match() {
        let primary = CandidateSet {
            items: (0..MAX_FILES)
                .map(|index| format!("src/primary{index}.rs"))
                .collect(),
            truncated: false,
        };
        let ignored = CandidateSet {
            items: vec!["src/needle.rs".into()],
            truncated: false,
        };
        let merged = merge_ignored(primary, ignored, &["needle"]);
        assert_eq!(
            merged.items.first().map(String::as_str),
            Some("src/needle.rs")
        );
        assert_eq!(merged.items.len(), MAX_FILES);
        assert!(merged.truncated);
        assert!(!merged
            .items
            .iter()
            .any(|path| path == "src/primary20000.rs"));
    }

    #[test]
    fn null_output_is_normalized_and_deduplicated() {
        let candidates = parse_null_paths(
            b"./src/main.rs\0src/main.rs\0../escape\0.git/config\0docs/read me.md\0",
            &[],
        );
        assert_eq!(candidates.items, vec!["src/main.rs", "docs/read me.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn unix_paths_keep_backslashes() {
        let candidates = parse_null_paths(b"a\\b.txt\0", &[]);
        assert_eq!(candidates.items, vec!["a\\b.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn project_paths_cannot_escape_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let inside = root.join("ok.txt");
        std::fs::write(&inside, "ok").unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "no").unwrap();
        assert_eq!(
            resolve_project_file(&root, Path::new("ok.txt")).unwrap(),
            inside.canonicalize().unwrap()
        );
        assert!(resolve_project_file(&root, Path::new("../outside.txt")).is_err());
    }

    #[test]
    fn git_fallback_lists_tracked_untracked_and_optional_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/tracked.rs"), "tracked\n").unwrap();
        std::fs::write(dir.path().join("untracked.md"), "untracked\n").unwrap();
        std::fs::write(dir.path().join("ignored.log"), "ignored\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignored.log\n").unwrap();
        let status = Command::new("git")
            .args(["add", "src/tracked.rs", ".gitignore"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());

        let visible = list_with_git(dir.path(), false, &[]).unwrap();
        let visible = visible.items;
        assert!(visible.contains(&"src/tracked.rs".to_string()));
        assert!(visible.contains(&"untracked.md".to_string()));
        assert!(!visible.contains(&"ignored.log".to_string()));

        std::fs::write(dir.path().join("deleted.rs"), "deleted\n").unwrap();
        let status = Command::new("git")
            .args(["add", "deleted.rs"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::remove_file(dir.path().join("deleted.rs")).unwrap();
        let visible = list_with_git(dir.path(), false, &[]).unwrap();
        assert!(!visible.items.contains(&"deleted.rs".to_string()));

        let all = list_with_git(dir.path(), true, &[]).unwrap();
        let all = all.items;
        assert!(all.contains(&"ignored.log".to_string()));
    }

    #[test]
    fn write_create_and_delete_keep_revisions_and_refuse_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let created = create_project_file(dir.path(), "notes.txt", "first\n").unwrap();
        assert_eq!(created.path, "notes.txt");
        assert_eq!(created.sha256, sha256_hex(b"first\n"));
        assert_eq!(created.bytes, 6);
        assert_eq!(
            create_project_file(dir.path(), "notes.txt", "again").unwrap_err(),
            FileEditError::Conflict("a file already exists at notes.txt".into())
        );

        let mismatched =
            write_project_file(dir.path(), "notes.txt", "second\n", &"0".repeat(64)).unwrap_err();
        assert_eq!(
            mismatched,
            FileEditError::Conflict("this file changed on disk since it was opened".into())
        );
        let written =
            write_project_file(dir.path(), "notes.txt", "second\n", &created.sha256).unwrap();
        assert_eq!(written.sha256, sha256_hex(b"second\n"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "second\n"
        );

        let missing =
            write_project_file(dir.path(), "missing.txt", "x", &created.sha256).unwrap_err();
        assert_eq!(
            missing,
            FileEditError::NotFound("file does not exist: missing.txt".into())
        );
        let not_hex = write_project_file(dir.path(), "notes.txt", "x", "not-a-hash").unwrap_err();
        assert!(matches!(not_hex, FileEditError::Invalid(_)));
        let stale_delete =
            delete_project_file(dir.path(), "notes.txt", &created.sha256).unwrap_err();
        assert_eq!(
            stale_delete,
            FileEditError::Conflict("this file changed on disk since it was opened".into())
        );
        let deleted = delete_project_file(dir.path(), "notes.txt", &written.sha256).unwrap();
        assert_eq!(deleted.sha256, written.sha256);
        assert!(!dir.path().join("notes.txt").exists());
    }

    #[test]
    fn file_mutations_refuse_escapes_metadata_and_binary_content() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "x").unwrap();
        std::fs::write(dir.path().join("real.txt"), "real").unwrap();
        std::fs::create_dir_all(dir.path().join("nested")).unwrap();
        let hash = sha256_hex(b"real");

        for path in [
            "../outside.txt",
            "/etc/passwd",
            ".git/config",
            "nested/../real.txt",
            "nested/",
        ] {
            let error = write_project_file(dir.path(), path, "x", &hash).unwrap_err();
            assert!(
                matches!(
                    error,
                    FileEditError::Invalid(_) | FileEditError::NotFound(_)
                ),
                "{path}: {error:?}"
            );
            assert!(matches!(
                create_project_file(dir.path(), path, "").unwrap_err(),
                FileEditError::Invalid(_)
            ));
        }
        let missing_parent = create_project_file(dir.path(), "missing/child.txt", "").unwrap_err();
        assert_eq!(
            missing_parent,
            FileEditError::NotFound("folder does not exist: missing".into())
        );
        let binary = write_project_file(dir.path(), "real.txt", "bin\0ary", &hash).unwrap_err();
        assert_eq!(
            binary,
            FileEditError::Invalid("binary files cannot be edited here".into())
        );
        let huge = "x".repeat(MAX_FILE_WRITE_BYTES + 1);
        let too_large = write_project_file(dir.path(), "real.txt", &huge, &hash).unwrap_err();
        assert!(matches!(too_large, FileEditError::Invalid(_)));

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
            let escaped = create_project_file(dir.path(), "escape/child.txt", "").unwrap_err();
            assert!(matches!(escaped, FileEditError::Invalid(_)), "{escaped:?}");
            std::os::unix::fs::symlink(
                outside.path().join("target.txt"),
                dir.path().join("link.txt"),
            )
            .unwrap();
            let through_link = write_project_file(dir.path(), "link.txt", "x", &hash).unwrap_err();
            assert!(
                matches!(through_link, FileEditError::Invalid(_)),
                "{through_link:?}"
            );
            let delete_link = delete_project_file(dir.path(), "link.txt", &hash).unwrap_err();
            assert!(
                matches!(delete_link, FileEditError::Invalid(_)),
                "{delete_link:?}"
            );
        }
    }
}
