//! File references a transcript already contains.
//!
//! A terminal cannot click a link, so Baton turns the common `path:line`
//! shapes a harness prints into a picker a person can open at the exact line.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

/// One file reference found in transcript text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    /// The path as written, so the picker shows what the harness printed.
    pub path: String,
    pub line: Option<u64>,
    pub column: Option<u64>,
    /// The trimmed source line, capped so one long line cannot fill the row.
    pub context: String,
    /// The existing file to open, resolved from the thread directory or the repository root.
    pub absolute: PathBuf,
}

const MAX_LINKS: usize = 50;
const MAX_CONTEXT_CHARS: usize = 120;
/// A printed path spans at most ten words and a file name at most 255 bytes,
/// so left growth stops there.
const MAX_SPACED_WORDS: usize = 10;
const MAX_SPACED_WORD_BYTES: usize = 255;

fn suffix_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"(?P<path>[A-Za-z0-9_.~@+/-]+\.[A-Za-z0-9_+-]+)(?::(?P<line>[0-9]+)(?::(?P<column>[0-9]+))?|#L(?P<hash_line>[0-9]+))",
        )
        .expect("file link suffix regex")
    })
}

fn timestamp_path_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"(?P<path>[A-Za-z0-9_.~@+/-]*[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt_][0-9]{2}:[0-9]{2}(?::[0-9]{2}(?:\.[0-9]+)?)?[+-][0-9]{2}:?[0-9]{2})(?::(?P<line>[0-9]+)(?::(?P<column>[0-9]+))?)?",
        )
        .expect("timestamp path regex")
    })
}

fn node_stack_frame_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"^\s*at\s+[^\r\n(]+\((?P<path>[^\r\n]+):(?P<line>[0-9]+):(?P<column>[0-9]+)\)\s*$",
        )
        .expect("node stack frame regex")
    })
}

fn pip_requirement_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"\(from line (?P<line>[0-9]+) of (?P<path>[^()\r\n]+)\)")
            .expect("pip requirement regex")
    })
}

fn git_config_line_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"fatal: bad config line (?P<line>[0-9]+) in file (?P<path>[^\r\n]+)")
            .expect("git config line regex")
    })
}

fn line_column_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"(?P<line>[0-9]+):(?P<column>[0-9]+)").expect("line column regex")
    })
}

fn paren_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"(?P<path>[A-Za-z0-9_.~@+/-]+\.[A-Za-z0-9_+-]+)\((?P<line>[0-9]+)(?:-[0-9]+)?(?:,[ ]*(?P<column>[0-9]+)(?:-[0-9]+|,[0-9]+,[0-9]+)?)?\)",
        )
        .expect("parenthesized file link regex")
    })
}

fn verbatim_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"(?P<path>\\\\\?\\(?:[A-Za-z]:|UNC\\[^\\\s:]+\\[^\\\s:]+)[^:\r\n]*\.[A-Za-z0-9_+-]+):(?P<line>[0-9]+)(?::(?P<column>[0-9]+))?",
        )
        .expect("windows verbatim file link regex")
    })
}

/// Rust tools print Win32 verbatim paths (`\\?\C:\...`, `\\?\UNC\server\share\...`).
/// The ordinary suffix regexes exclude the backslash and drive colon, so keep
/// the whole root here and let the platform resolve it.
fn verbatim_candidate(line: &str) -> Option<(String, Option<u64>, Option<u64>)> {
    let caps = verbatim_regex().captures(line)?;
    let path = caps.name("path")?.as_str().to_string();
    let line_number = caps
        .name("line")
        .and_then(|m| m.as_str().parse::<u64>().ok());
    let column = caps
        .name("column")
        .and_then(|m| m.as_str().parse::<u64>().ok());
    Some((path, line_number, column))
}

fn quoted_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r#"["'](?P<path>[^"'\n]+)["'],?[ ]+lines?[ ]+(?P<line>[0-9]+)(?::(?P<column>[0-9]+)|,[ ]*col(?:umn)?[ ]+(?P<word_column>[0-9]+))?"#,
        )
        .expect("quoted file link regex")
    })
}

/// The tail of the compiler `"path", line 9, column 2` shape, matched from the
/// closing quote. The quoted-line rule owns that shape, so the shell-quoted
/// rule must not add a second line-less link for the same file.
fn quoted_line_tail_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r#"^["']?,?[ ]+lines?[ ]+[0-9]+"#).expect("quoted line tail regex")
    })
}

/// R prints a source reference as `path#line`: traceback frames
/// (`2: g() at a.R#12`), sourced errors (`Error in g() (from a.R#12) : msg`)
/// and the browser (`debug at a.R#12: expr`). The extension check keeps an
/// issue number or anchor after another path out, and the caller checks the
/// character after the number because the regex crate has no lookahead.
fn r_source_reference_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"(?P<path>[A-Za-z0-9_.~@+/-]+\.[Rr])#(?P<line>[0-9]+)")
            .expect("R source reference regex")
    })
}

/// Erlang's shell, escript and EUnit print `in function a:foo/1 (src/a.erl, line 12)`.
/// The extension check keeps `(notes.txt, line 3)` in prose out of the links.
fn erlang_stack_frame_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"\((?P<path>[A-Za-z0-9_.~@+/-]+\.(?i:erl|hrl|escript)), line (?P<line>[0-9]+)\)",
        )
        .expect("Erlang stack frame regex")
    })
}

/// Erlang prints a raw stack frame as `{a,foo,1,[{file,"src/a.erl"},{line,12}]}`.
fn erlang_file_tuple_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r#"["'](?P<path>[^"'\n]+)["']\},\{line,(?P<line>[0-9]+)\}"#)
            .expect("Erlang file tuple regex")
    })
}

/// The Erlang tuple regex owns the line in `"path"},{line,N}`, so the
/// shell-quoted rule must not add a second line-less link for the same file.
fn erlang_line_tail_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"^["']?\},\{line,[0-9]+\}"#).expect("Erlang line tail regex"))
}

/// Links from the newest text first. A candidate must resolve to an existing
/// regular file, so a version number or a URL cannot become one. Git paths
/// resolve from the nearest repository root above `cwd` when one exists.
pub fn scan<'a>(texts: impl IntoIterator<Item = &'a str>, cwd: &Path) -> Vec<FileLink> {
    let repo_root = find_repo_root(cwd);
    let context = LinkContext {
        cwd,
        repo_root: &repo_root,
    };
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    let texts: Vec<&str> = texts.into_iter().collect();
    for text in texts.into_iter().rev() {
        for line in text.lines().rev() {
            for link in line_links(line, &context) {
                let key = (link.path.clone(), link.line, link.column);
                if seen.insert(key) {
                    links.push(link);
                    if links.len() >= MAX_LINKS {
                        return links;
                    }
                }
            }
        }
    }
    links
}

struct LinkContext<'a> {
    cwd: &'a Path,
    repo_root: &'a Path,
}

impl LinkContext<'_> {
    fn resolved(
        &self,
        raw: &str,
        line: Option<u64>,
        column: Option<u64>,
        source: &str,
    ) -> Option<FileLink> {
        resolved_in(raw, line, column, self.cwd, source)
    }

    fn resolved_in_repo(&self, raw: &str, source: &str) -> Option<FileLink> {
        resolved_in(raw, None, None, self.repo_root, source).or_else(|| {
            (self.repo_root != self.cwd)
                .then(|| resolved_in(raw, None, None, self.cwd, source))
                .flatten()
        })
    }

    fn resolved_in_repo_exact(&self, raw: &str, source: &str) -> Option<FileLink> {
        resolved_exact_in(raw, None, None, self.repo_root, source).or_else(|| {
            (self.repo_root != self.cwd)
                .then(|| resolved_exact_in(raw, None, None, self.cwd, source))
                .flatten()
        })
    }
}

/// The root Git prints paths relative to: the nearest ancestor of `cwd`
/// holding a `.git` folder or file (a submodule or linked worktree), else `cwd`.
fn find_repo_root(cwd: &Path) -> PathBuf {
    let absolute = if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|current| current.join(cwd))
            .unwrap_or_else(|_| cwd.to_path_buf())
    };
    absolute
        .ancestors()
        .find(|ancestor| ancestor.join(".git").exists())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cwd.to_path_buf())
}

fn words_with_offsets(text: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(from) = start.take() {
                words.push((from, &text[from..index]));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(from) = start {
        words.push((from, &text[from..]));
    }
    words
}

fn join_words(words: &[(usize, &str)]) -> String {
    words
        .iter()
        .map(|(_, word)| *word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_user_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '"' | '\''
                | '`'
                | '<'
                | '>'
                | '|'
                | ','
                | ';'
                | '('
                | ')'
                | '{'
                | '}'
                | '['
                | ']'
                | '/'
                | '\\'
                | '@'
        )
}

fn is_host_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-')
}

/// Yarn and pnpm print local packages as `pkg@workspace:packages/pkg`.
const LOCAL_PACKAGE_SCHEMES: [&str; 5] = ["workspace", "file", "link", "portal", "patch"];

fn is_remote_path_char(ch: char) -> bool {
    !ch.is_whitespace() && !matches!(ch, '"' | '\'' | '`' | '<' | '>' | '|' | ',' | ';')
}

/// Byte ranges that name a path on another machine: from the `@` of an scp or
/// rsync target (`user@host:path`) through the end of the target, including a
/// quoted path (`host:"/tmp/a b"`, `"user@host:my dir/a.txt"`). A candidate
/// that starts inside one of these ranges names no local file.
fn remote_target_ranges(line: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if !line.contains('@') {
        return ranges;
    }
    for (at, _) in line.match_indices('@') {
        let mut user_start = at;
        for (index, ch) in line[..at].char_indices().rev() {
            if is_user_delimiter(ch) {
                break;
            }
            user_start = index;
        }
        if user_start == at {
            continue;
        }
        // A `@` inside a local path component (`system/foo@bar.service`) names
        // no user@host.
        if line[..user_start]
            .chars()
            .next_back()
            .is_some_and(|before| before == '/' || before == '\\')
        {
            continue;
        }
        let after_at = &line[at + 1..];
        let host_end = if let Some(rest) = after_at.strip_prefix('[') {
            let Some(close) = rest.find(']') else {
                continue;
            };
            at + 2 + close + 1
        } else {
            let length: usize = after_at
                .chars()
                .take_while(|ch| is_host_char(*ch))
                .map(char::len_utf8)
                .sum();
            let host = &after_at[..length];
            let mut host_chars = host.chars();
            let starts_alphanumeric = host_chars.next().is_some_and(char::is_alphanumeric);
            if !starts_alphanumeric || host_chars.next().is_none() {
                continue;
            }
            at + 1 + length
        };
        if line.as_bytes().get(host_end) != Some(&b':') {
            continue;
        }
        let host = &line[at + 1..host_end];
        if LOCAL_PACKAGE_SCHEMES.contains(&host) {
            continue;
        }
        let path_start = host_end + 1;
        let after_colon = &line[path_start..];
        let Some(first) = after_colon.chars().next() else {
            continue;
        };
        // `bob@x.com: see src/a.ts` is a sentence, not a target.
        if first.is_whitespace() {
            continue;
        }
        // A line number (`host:12` or `host:12:5`) is not a path.
        if first.is_ascii_digit() {
            let digits: usize = after_colon
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .map(char::len_utf8)
                .sum();
            let rest = &after_colon[digits..];
            match rest.chars().next() {
                None => continue,
                Some(':') => continue,
                Some(ch) if !is_remote_path_char(ch) => continue,
                _ => {}
            }
        }
        let quoted_whole = line[..user_start]
            .chars()
            .next_back()
            .filter(|ch| *ch == '"' || *ch == '\'');
        let end = if let Some(quote) = quoted_whole {
            match line[path_start..].find(quote) {
                Some(offset) => path_start + offset + quote.len_utf8(),
                None => line.len(),
            }
        } else if let Some(quote) = line[path_start..]
            .chars()
            .next()
            .filter(|ch| *ch == '"' || *ch == '\'')
        {
            let body = &line[path_start + 1..];
            let mut end = line.len();
            let mut escaped = false;
            for (offset, ch) in body.char_indices() {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    end = path_start + 1 + offset + 1;
                    break;
                }
            }
            end
        } else {
            let mut end = line.len();
            let mut escaped = false;
            for (offset, ch) in line[path_start..].char_indices() {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if !is_remote_path_char(ch) && ch != '\\' {
                    end = path_start + offset;
                    break;
                }
            }
            end
        };
        if end > at {
            ranges.push((at, end));
        }
    }
    ranges
}

struct ShellQuotedSpan {
    inner_start: usize,
    inner_end: usize,
    text: String,
}

fn is_quote_glued_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '/' || ch == '\\'
}

/// A quote opens a shell-quoted token only at a token start: not after a word
/// character, underscore, or path separator, so a prose apostrophe (`don't`)
/// or a quote glued to a path (`other/'my dir/a.txt'`) never does. A Python
/// string prefix (`b'...'`) still opens one.
fn quote_opens_at(line: &str, index: usize) -> bool {
    let before = &line[..index];
    let Some(previous) = before.chars().next_back() else {
        return true;
    };
    if !is_quote_glued_char(previous) {
        return true;
    }
    let trimmed = before.trim_end_matches(['b', 'B', 'r', 'R', 'u', 'U', 'f', 'F']);
    let prefix = before.len() - trimmed.len();
    if prefix == 0 || prefix > 2 {
        return false;
    }
    !trimmed.chars().next_back().is_some_and(is_quote_glued_char)
}

/// Inner spans and decoded text of shell-quoted tokens: `ls` prints names with
/// spaces, quotes, `!`, or `&` inside `"..."` or `'...'`, and GNU ls joins an
/// apostrophe as `'it'\''s & co.md'`.
fn shell_quoted_spans(line: &str) -> Vec<ShellQuotedSpan> {
    let mut spans = Vec::new();
    if !line.contains('"') && !line.contains('\'') {
        return spans;
    }
    let mut index = 0;
    while index < line.len() {
        let Some(ch) = line[index..].chars().next() else {
            break;
        };
        if ch != '"' && ch != '\'' {
            index += ch.len_utf8();
            continue;
        }
        if !quote_opens_at(line, index) {
            index += ch.len_utf8();
            continue;
        }
        if ch == '\'' {
            if let Some(span) = shell_escaped_quoted_span(line, index) {
                index = span.inner_end + 1;
                spans.push(span);
                continue;
            }
        }
        let Some(relative) = line[index + 1..].find(ch) else {
            break;
        };
        let inner_end = index + 1 + relative;
        spans.push(ShellQuotedSpan {
            inner_start: index + 1,
            inner_end,
            text: line[index + 1..inner_end].to_string(),
        });
        index = inner_end + ch.len_utf8();
    }
    spans
}

/// Curly quotes (`\u{201C}\u{2026}\u{201D}`, `\u{2018}\u{2026}\u{2019}`) name their opening side,
/// so each pair has its own pass. A straight- or curly-single-quoted path
/// inside curly prose (`\u{201C}Can't open 'my dir/a.txt'\u{201D}`) stays
/// readable because the outer span never swallows the inner one.
fn curly_quoted_spans(line: &str) -> Vec<ShellQuotedSpan> {
    let mut spans = Vec::new();
    if line.contains('\u{201C}') {
        let mut open: Option<usize> = None;
        for (index, ch) in line.char_indices() {
            match ch {
                '\u{201C}' => open = Some(index),
                '\u{201D}' => {
                    if let Some(start) = open.take() {
                        let inner_start = start + '\u{201C}'.len_utf8();
                        spans.push(ShellQuotedSpan {
                            inner_start,
                            inner_end: index,
                            text: line[inner_start..index].to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    if !line.contains('\u{2018}') {
        return spans;
    }
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut position = 0;
    while position < chars.len() {
        if chars[position].1 != '\u{2018}' {
            position += 1;
            continue;
        }
        let inner_start = chars[position].0 + chars[position].1.len_utf8();
        let mut cursor = position + 1;
        let mut found = None;
        while cursor < chars.len() {
            let (close_index, close_char) = chars[cursor];
            if close_char == '\u{2018}' {
                break;
            }
            if close_char == '\u{2019}'
                && !chars
                    .get(cursor + 1)
                    .is_some_and(|(_, next)| next.is_alphanumeric())
            {
                found = Some((close_index, cursor));
                break;
            }
            cursor += 1;
        }
        match found {
            Some((close_index, close_position)) => {
                spans.push(ShellQuotedSpan {
                    inner_start,
                    inner_end: close_index,
                    text: line[inner_start..close_index].to_string(),
                });
                position = close_position + 1;
            }
            None => {
                position = if cursor < chars.len() && chars[cursor].1 == '\u{2018}' {
                    cursor
                } else {
                    chars.len()
                };
            }
        }
    }
    spans
}

/// GNU ls writes an apostrophe as `'it'\''s & co.md'`: after a closing quote,
/// `\'` reopens another single-quoted chunk. A `$'` chunk after the token
/// continues the name past what this reads, so no shortened name is offered.
fn shell_escaped_quoted_span(line: &str, open: usize) -> Option<ShellQuotedSpan> {
    if !line[open..].starts_with('\'') || !line[open..].contains("\\''") {
        return None;
    }
    let mut text = String::new();
    let mut cursor = open + 1;
    let mut saw_escape = false;
    loop {
        let relative = line[cursor..].find('\'')?;
        let close = cursor + relative;
        text.push_str(&line[cursor..close]);
        let after = &line[close + 1..];
        if after.starts_with("\\''") {
            saw_escape = true;
            text.push('\'');
            cursor = close + 1 + 3;
            continue;
        }
        if !saw_escape || after.starts_with("$'") {
            return None;
        }
        return Some(ShellQuotedSpan {
            inner_start: open + 1,
            inner_end: close,
            text,
        });
    }
}

fn is_spaced_word_char(ch: char) -> bool {
    !ch.is_whitespace()
        && !matches!(
            ch,
            '(' | ')' | '[' | ']' | '{' | '}' | '\'' | '"' | ',' | ';' | '<' | '>' | '|' | '`'
        )
}

/// Whether the two characters before `start` are where a tool printed the
/// path: line start or indent, a column gap, or a `label: `.
fn printed_path_start(line: &str, start: usize) -> bool {
    let last: Vec<char> = line[..start].chars().rev().take(2).collect();
    if last.iter().all(|ch| ch.is_whitespace()) {
        return true;
    }
    if last
        .first()
        .is_some_and(|ch| ch.is_whitespace() && *ch != ' ')
    {
        return true;
    }
    last.len() == 2 && last[1] == ':' && last[0].is_whitespace()
}

fn filename_word_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"\.[\p{L}\p{N}][\p{L}\p{N}\p{M}_+-]*(?::[0-9]+(?:-[0-9]+(?::[0-9]+)?|:[0-9]+(?:-[0-9]+(?::[0-9]+)?)?)?)?[.,;:!?]*$",
        )
        .expect("filename word regex")
    })
}

/// rg, grep, and git grep print a relative path with an unquoted spaced first
/// folder (`My Docs/a.txt:1:hello`), so the path regex starts at its second
/// word. Walk the words to the left back to where the tool printed the path.
/// A sibling file or a flag ends the walk. Every guess costs a file check, so
/// no other start is offered.
fn grow_left_spaced_path(line: &str, start: usize) -> Option<usize> {
    let mut start_index = start;
    for _ in 0..=MAX_SPACED_WORDS {
        if printed_path_start(line, start_index) {
            return (start_index < start).then_some(start_index);
        }
        let word_end = start_index.checked_sub(1)?;
        if line.as_bytes()[word_end] != b' ' {
            return None;
        }
        let mut word_start = word_end;
        let earliest = word_end.saturating_sub(MAX_SPACED_WORD_BYTES);
        while word_start > earliest {
            let Some(previous) = line[..word_start].chars().next_back() else {
                break;
            };
            if !is_spaced_word_char(previous) {
                break;
            }
            word_start -= previous.len_utf8();
        }
        let word = &line[word_start..word_end];
        if word.is_empty()
            || word.contains("://")
            || word.starts_with('-')
            || filename_word_regex().is_match(word)
        {
            return None;
        }
        start_index = word_start;
    }
    None
}

fn is_route_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '~' | '@' | '+' | '-' | '/')
}

/// Route folders (`app/(shop)/[id]/page.tsx`, SvelteKit `[id=int]`, TanStack
/// `{-$locale}`) put `()`, `[]`, `{}`, `=` and `$` inside a printed path where
/// the suffix regexes stop. Walk left over balanced folder groups and plain path
/// characters, without joining wrapper punctuation or an assignment (`KEY=...`).
fn grow_left_route_folder(line: &str, start: usize) -> Option<usize> {
    let mut cursor = start;
    while let Some(previous) = line[..cursor].chars().next_back() {
        if is_route_path_char(previous) {
            let mut from = cursor;
            while let Some(ch) = line[..from].chars().next_back() {
                if !is_route_path_char(ch) {
                    break;
                }
                from -= ch.len_utf8();
            }
            cursor = from;
            continue;
        }
        let open = match previous {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => break,
        };
        let mut scan = cursor - previous.len_utf8();
        let mut depth = 1usize;
        let mut opener = None;
        while scan > 0 {
            let Some(ch) = line[..scan].chars().next_back() else {
                break;
            };
            if ch == previous {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    opener = Some(scan - ch.len_utf8());
                    break;
                }
            } else if ch.is_whitespace() || ch == '/' {
                break;
            }
            scan -= ch.len_utf8();
        }
        let Some(opener) = opener else {
            break;
        };
        cursor = opener;
    }
    (cursor < start).then_some(cursor)
}

/// A shell-quoted name is worth a file check only when it can name a file: a
/// glob (`src/*.ts`), markup (`</div>`), a URL, or a bare word (`"done"`) is
/// not one, and every candidate costs a file lookup.
fn quoted_name_is_path_candidate(text: &str) -> bool {
    if text.is_empty() || text.contains("://") || text.starts_with("http") {
        return false;
    }
    if text
        .chars()
        .any(|ch| matches!(ch, '*' | '?' | '<' | '>' | '{' | '}' | '|' | '\n'))
    {
        return false;
    }
    if text.contains('/') || text.contains('\\') {
        return true;
    }
    let name = text.rsplit(['/', '\\']).next().unwrap_or(text);
    name.contains('.') && !name.starts_with('.') && !name.ends_with('.')
}

/// `git diff` and `git show` name both sides of a binary change with the same
/// a/ and b/ prefixes as the other diff headers: `Binary files a/old and
/// b/new differ`. The unprefixed paths are the repo-root files.
fn git_binary_files(line: &str) -> Vec<&str> {
    let Some(rest) = line.strip_prefix("Binary files ") else {
        return Vec::new();
    };
    let Some(rest) = rest.strip_suffix(" differ") else {
        return Vec::new();
    };
    let Some((old, new)) = rest.split_once(" and ") else {
        return Vec::new();
    };
    [old.trim(), new.trim()]
        .into_iter()
        .map(|path| {
            path.strip_prefix("a/")
                .or_else(|| path.strip_prefix("b/"))
                .unwrap_or(path)
        })
        .collect()
}

// --- Markdown destinations -------------------------------------------------

const MAX_MARKDOWN_DESTINATION_BYTES: usize = 2048;
const MAX_SAFE_POSITION: u64 = 9_007_199_254_740_991;
const MAX_BARE_EXTENSIONLESS_TOKEN_BYTES: usize = 120;
const ESCAPABLE_MARKDOWN_PUNCTUATION: &str = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";

fn is_escapable_markdown_punctuation(ch: char) -> bool {
    ch.is_ascii() && ESCAPABLE_MARKDOWN_PUNCTUATION.contains(ch)
}

fn is_known_extensionless_filename(name: &str) -> bool {
    matches!(
        name,
        "Makefile"
            | "makefile"
            | "GNUmakefile"
            | "Dockerfile"
            | "Containerfile"
            | "Jenkinsfile"
            | "Snakefile"
            | "justfile"
            | "Justfile"
            | "Rakefile"
            | "Gemfile"
            | "Podfile"
            | "Brewfile"
            | "Vagrantfile"
            | "Dangerfile"
            | "Fastfile"
            | "Appfile"
            | "Pipfile"
            | "PKGBUILD"
            | "APKBUILD"
            | "Procfile"
            | "LICENSE"
            | "README"
            | "CHANGELOG"
            | "AUTHORS"
            | "NOTICE"
            | "CONTRIBUTING"
            | "CODEOWNERS"
    )
}

fn bare_filename_tokens(line: &str) -> Vec<(usize, &str)> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    for (index, ch) in line.char_indices() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '(' | ')' | '[' | ']' | '{' | '}' | '\'' | '"' | ',' | ';' | '<' | '>' | '|' | '`'
            )
        {
            if let Some(token_start) = start.take() {
                tokens.push((token_start, &line[token_start..index]));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(token_start) = start {
        tokens.push((token_start, &line[token_start..]));
    }
    tokens
}

fn is_bare_extensionless_path_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || is_unicode_mark(ch)
        || matches!(
            ch,
            '_' | '.'
                | '~'
                | '@'
                | '+'
                | '-'
                | '/'
                | '%'
                | '$'
                | '\u{30FB}'
                | '\u{FF65}'
                | '\u{301C}'
                | '\u{FF5E}'
        )
}

/// Orca's bare filename scanner links a known extensionless project file when
/// it is the whole token or the leaf of a relative path. The host's file check
/// keeps prose words and remote targets out.
fn bare_extensionless_filename_candidate(token: &str) -> Option<(&str, Option<u64>, Option<u64>)> {
    let token = token.trim_end_matches(['.', '!', '?', ':']);
    if token.is_empty()
        || token.len() > MAX_BARE_EXTENSIONLESS_TOKEN_BYTES
        || token.contains("://")
        || token.starts_with("//")
    {
        return None;
    }
    let (path, line_number, column) = split_colon_location(token);
    if path.is_empty() || !path.chars().all(is_bare_extensionless_path_char) {
        return None;
    }
    let name = after_last_separator(path);
    if !is_known_extensionless_filename(name) {
        return None;
    }
    Some((path, line_number, column))
}

/// A bare token split out of `https://host/(Podfile)` loses the scheme prefix
/// that `is_inside_uri_scheme` looks for, so walk back to whitespace first.
fn bare_token_inside_uri_scheme(line: &str, start: usize) -> bool {
    let chunk_start = line[..start].rfind(char::is_whitespace).map_or(0, |index| {
        index + line[index..].chars().next().map_or(1, char::len_utf8)
    });
    line[chunk_start..start].contains("://")
}

fn windows_relative_root_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^(?:\.{1,2}|~|%\w+(?:\([Xx]86\))?%|\$(?:env:)?[A-Za-z_]\w*)\\")
            .expect("windows relative root regex")
    })
}

/// Orca's Windows absolute shape: a drive root, or two matching separators
/// (`//server/share`, `\\server\share`). A single leading slash is POSIX.
fn is_windows_absolute_path_like(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && (bytes[0] == b'/' || bytes[0] == b'\\') {
        return bytes[1] == bytes[0];
    }
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn has_backslash_before_closer_or_hash(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'\\' && matches!(pair[1], b')' | b']' | b'#'))
}

fn has_non_escape_backslash(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.clone().next() {
                Some(next) if is_escapable_markdown_punctuation(next) => {
                    chars.next();
                }
                _ => return true,
            }
        }
    }
    false
}

/// Windows destinations use `\` as a separator (`C:\me\.config`, `src\.config`),
/// not as a Markdown escape, except where the escapes are deliberate (`src\#x.md`
/// reads as an escaped `#` first and keeps the literal backslash reading second).
fn unescape_markdown_destination(destination: &str) -> String {
    if is_windows_absolute_path_like(destination)
        || (!destination.contains('/')
            && (!has_backslash_before_closer_or_hash(destination)
                || windows_relative_root_regex().is_match(destination)))
        || has_non_escape_backslash(destination)
    {
        return destination.to_string();
    }
    let mut unescaped = String::with_capacity(destination.len());
    let mut chars = destination.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let mut lookahead = chars.clone();
            if let Some(next) = lookahead.next() {
                if is_escapable_markdown_punctuation(next) {
                    unescaped.push(next);
                    chars = lookahead;
                    continue;
                }
            }
        }
        unescaped.push(ch);
    }
    unescaped
}

/// The end of the last separator or dot-shaped path mark in a Markdown
/// destination (Orca's `lastPathMark`), used to keep a folder `#` (`C#/App.cs`)
/// while dropping a `#fragment` that follows a file name.
fn last_path_mark(href: &str) -> isize {
    let chars: Vec<(usize, char)> = href.char_indices().collect();
    let mut last: isize = -1;
    for (position, &(index, ch)) in chars.iter().enumerate() {
        if ch == '/' || ch == '\\' {
            last = index as isize;
        } else if ch == '.' {
            let Some(&(next_index, next)) = chars.get(position + 1) else {
                continue;
            };
            if !next.is_ascii_digit() {
                last = next_index as isize;
            } else {
                let mut cursor = position + 1;
                while cursor < chars.len() && chars[cursor].1.is_ascii_digit() {
                    cursor += 1;
                }
                if let Some(&(letter_index, letter)) = chars.get(cursor) {
                    if letter.is_ascii_alphabetic() {
                        last = letter_index as isize;
                    }
                }
            }
        } else if !ch.is_ascii_digit()
            && chars
                .get(position + 1)
                .is_some_and(|(_, next)| *next == '.')
        {
            last = chars[position + 1].0 as isize;
        }
    }
    last
}

fn after_last_separator(name: &str) -> &str {
    match name.rfind(['/', '\\']) {
        Some(index) => &name[index + 1..],
        None => name,
    }
}

fn strip_colon_location_suffix(name: &str) -> &str {
    let mut current = name;
    for _ in 0..2 {
        let Some(colon) = current.rfind(':') else {
            break;
        };
        let digits = &current[colon + 1..];
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        current = &current[..colon];
    }
    current
}

fn has_file_extension(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    let mut extension = name[dot + 1..].chars();
    match extension.next() {
        Some(first) if first.is_ascii_alphabetic() => {
            extension.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }
        _ => false,
    }
}

fn markdown_fragment_index(href: &str) -> Option<usize> {
    let last_mark = last_path_mark(href);
    let mut previous = 0usize;
    let mut index = href.find('#');
    while let Some(position) = index {
        if !((position as isize) < last_mark || position + 1 == href.len()) {
            break;
        }
        let name = strip_colon_location_suffix(after_last_separator(&href[previous..position]));
        if has_file_extension(name) || is_known_extensionless_filename(name) {
            break;
        }
        previous = position;
        index = href[position + 1..]
            .find('#')
            .map(|offset| position + 1 + offset);
    }
    index
}

fn line_hash_fragment_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^#[Ll]([0-9]+)(?:[Cc]([0-9]+))?(?:[-\u{2013}][Ll]?[0-9]+(?:[Cc][0-9]+)?)?$")
            .expect("line hash fragment regex")
    })
}

fn parse_line_hash_fragment(fragment: &str) -> Option<(Option<u64>, Option<u64>)> {
    let captures = line_hash_fragment_regex().captures(fragment)?;
    let position = |group: usize| {
        captures
            .get(group)
            .and_then(|matched| matched.as_str().parse::<u64>().ok())
            .filter(|value| *value > 0 && *value <= MAX_SAFE_POSITION)
    };
    Some((position(1), position(2)))
}

fn path_query_index(text: &str) -> Option<usize> {
    let start = if text.starts_with("\\\\?\\") { 4 } else { 0 };
    text[start..].find('?').map(|offset| start + offset)
}

fn has_url_scheme(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    for ch in chars {
        match ch {
            ':' => return true,
            other if other.is_ascii_alphanumeric() || matches!(other, '+' | '.' | '-') => {}
            _ => return false,
        }
    }
    false
}

/// `notes.md:12` / `notes.md:12:4`: an extensioned file name and a location,
/// which is also how a URL scheme would otherwise read the colon.
fn is_bare_file_link_location(text: &str) -> bool {
    let Some((name, rest)) = text.split_once(':') else {
        return false;
    };
    if name.is_empty() || name.contains('/') || name.contains('\\') || !has_file_extension(name) {
        return false;
    }
    let is_digits =
        |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let mut segments = rest.split(':');
    let Some(first) = segments.next() else {
        return false;
    };
    let second = segments.next();
    if segments.next().is_some() {
        return false;
    }
    is_digits(first) && second.is_none_or(is_digits)
}

fn split_colon_location(value: &str) -> (&str, Option<u64>, Option<u64>) {
    if let Some((path, line, column)) = split_colon_range_suffix(value) {
        return (path, Some(line), column);
    }
    let mut path = value;
    let mut numbers: Vec<Option<u64>> = Vec::new();
    while numbers.len() < 2 {
        let Some(colon) = path.rfind(':') else {
            break;
        };
        let digits = &path[colon + 1..];
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        if colon == 1
            && path
                .as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_alphabetic())
        {
            break;
        }
        numbers.push(
            digits
                .parse::<u64>()
                .ok()
                .filter(|value| *value > 0 && *value <= MAX_SAFE_POSITION),
        );
        path = &path[..colon];
    }
    match numbers.len() {
        0 => (path, None, None),
        1 => (path, numbers[0], None),
        _ => (path, numbers[1], numbers[0]),
    }
}

/// A line range suffix like `:42-64`, `:42–64`, or `:12:5–18:10`. It opens at
/// its first position.
fn split_colon_range_suffix(value: &str) -> Option<(&str, u64, Option<u64>)> {
    for (colon, _) in value.match_indices(':') {
        if colon == 1
            && value
                .as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_alphabetic())
        {
            continue;
        }
        if let Some((line, column)) = parse_colon_range_suffix(&value[colon + 1..]) {
            return Some((&value[..colon], line, column));
        }
    }
    None
}

fn parse_colon_range_suffix(suffix: &str) -> Option<(u64, Option<u64>)> {
    let bytes = suffix.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    let line = parse_positive_position(&suffix[..index]).flatten()?;
    let mut column = None;
    if bytes.get(index) == Some(&b':') {
        let mut end = index + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == index + 1 {
            return None;
        }
        column = parse_positive_position(&suffix[index + 1..end]).flatten();
        index = end;
    }
    let dash_len = range_dash_len(bytes, index)?;
    let mut cursor = index + dash_len;
    let range_start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == range_start {
        return None;
    }
    if bytes.get(cursor) == Some(&b':') {
        let mut end = cursor + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == cursor + 1 {
            return None;
        }
        cursor = end;
    }
    (cursor == bytes.len()).then_some((line, column))
}

fn parse_markdown_target(href: &str) -> Option<(String, Option<u64>, Option<u64>)> {
    let mut text = href.trim();
    if text.is_empty() || text.contains("://") || text.starts_with('#') {
        return None;
    }
    if has_url_scheme(text)
        && !is_windows_absolute_path_like(text)
        && !is_bare_file_link_location(text)
    {
        return None;
    }
    if let Some(query) = path_query_index(text) {
        text = &text[..query];
    }
    let mut fragment_line = None;
    let mut fragment_column = None;
    if let Some(fragment_index) = markdown_fragment_index(text) {
        if let Some((line, column)) = parse_line_hash_fragment(&text[fragment_index..]) {
            fragment_line = line;
            fragment_column = column;
        }
        text = &text[..fragment_index];
    }
    let (path, suffix_line, suffix_column) = split_colon_location(text);
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let line = fragment_line.or(suffix_line);
    let column = if fragment_line.is_some() || fragment_column.is_some() {
        fragment_column
    } else if line.is_some() {
        suffix_column
    } else {
        None
    };
    Some((path.to_string(), line, column))
}

struct MarkdownDestination {
    start: usize,
    end: usize,
    closing_index: usize,
}

struct MarkdownCandidate {
    start: usize,
    readings: Vec<(String, Option<u64>, Option<u64>)>,
}

struct MarkdownScan {
    candidates: Vec<MarkdownCandidate>,
    masked_line: Option<String>,
}

fn skip_markdown_whitespace(line: &str, mut index: usize, limit: usize) -> usize {
    while index < limit {
        let Some(ch) = line[index..].chars().next() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

fn markdown_escape_len(line: &str, index: usize) -> Option<usize> {
    if !line[index..].starts_with('\\') {
        return None;
    }
    let next = line[index + 1..].chars().next()?;
    is_escapable_markdown_punctuation(next).then_some(1 + next.len_utf8())
}

fn find_markdown_closing(line: &str, index: usize, limit: usize) -> Option<usize> {
    let after = skip_markdown_whitespace(line, index, limit);
    if line[after..].starts_with(')') {
        return Some(after);
    }
    let quote = line[after..].chars().next()?;
    if after == index || !matches!(quote, '"' | '\'' | '(') {
        return None;
    }
    let close_quote = if quote == '(' { ')' } else { quote };
    let mut cursor = after + quote.len_utf8();
    while cursor < limit {
        let ch = line[cursor..].chars().next()?;
        if ch == '\\' {
            if let Some(length) = markdown_escape_len(line, cursor) {
                cursor += length;
                continue;
            }
        }
        if ch == close_quote {
            let closing = skip_markdown_whitespace(line, cursor + close_quote.len_utf8(), limit);
            return line[closing..].starts_with(')').then_some(closing);
        }
        cursor += ch.len_utf8();
    }
    None
}

/// Windows route folders can appear escaped inside a Markdown destination
/// (`C:\repo\app\(auth)\page.tsx`). The closing parenthesis belongs to the
/// folder, not to the Markdown destination.
fn windows_parenthesized_folder_len(line: &str, open: usize, limit: usize) -> Option<usize> {
    if open >= limit || !line[open..limit].starts_with('(') {
        return None;
    }
    let mut cursor = open + 1;
    while cursor < limit {
        let ch = line[cursor..].chars().next()?;
        match ch {
            ')' => {
                if cursor == open + 1 {
                    return None;
                }
                let after = cursor + 1;
                let next = line[after..limit].chars().next()?;
                return matches!(next, '/' | '\\').then_some(after - open);
            }
            '(' | '<' | '>' | '/' | '\\' => return None,
            other if other.is_whitespace() => return None,
            _ => cursor += ch.len_utf8(),
        }
    }
    None
}

fn read_markdown_destination(line: &str, open_paren: usize) -> Option<MarkdownDestination> {
    let limit = line
        .len()
        .min(open_paren + MAX_MARKDOWN_DESTINATION_BYTES + 1);
    let mut start = skip_markdown_whitespace(line, open_paren + 1, limit);
    let angle = line[start..].starts_with('<');
    if angle {
        start += 1;
    }
    let windows_root = is_windows_absolute_path_like(&line[start..limit.min(start + 3)]);
    let mut depth = 0usize;
    let mut fallback_end: Option<usize> = None;
    let mut cursor = start;
    while cursor < limit {
        let ch = line[cursor..].chars().next()?;
        if ch == '\\' {
            if let Some(length) = markdown_escape_len(line, cursor) {
                if !angle && depth == 0 && windows_root && line[cursor + 1..].starts_with('(') {
                    if let Some(folder_len) =
                        windows_parenthesized_folder_len(line, cursor + 1, limit)
                    {
                        cursor += 1 + folder_len;
                        fallback_end.get_or_insert(cursor);
                        continue;
                    }
                }
                cursor += length;
                continue;
            }
        }
        if ch == '\n' || ch == '\r' || ch == '<' {
            break;
        }
        if angle {
            if ch == '>' {
                let Some(closing) = find_markdown_closing(line, cursor + 1, limit) else {
                    break;
                };
                if cursor > start {
                    return Some(MarkdownDestination {
                        start,
                        end: cursor,
                        closing_index: closing,
                    });
                }
                break;
            }
        } else if depth == 0 && (ch == ')' || ch.is_whitespace()) {
            let Some(closing) = find_markdown_closing(line, cursor, limit) else {
                break;
            };
            if cursor > start {
                return Some(MarkdownDestination {
                    start,
                    end: cursor,
                    closing_index: closing,
                });
            }
            break;
        }
        if !angle {
            match ch {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        cursor += ch.len_utf8();
    }
    fallback_end.map(|end| MarkdownDestination {
        start,
        end,
        closing_index: end,
    })
}

fn mask_ranges(line: &str, ranges: &[(usize, usize)]) -> String {
    let mut sorted = ranges.to_vec();
    sorted.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in sorted {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    let mut masked = String::with_capacity(line.len());
    let mut range_index = 0usize;
    for (index, ch) in line.char_indices() {
        while range_index < merged.len() && merged[range_index].1 <= index {
            range_index += 1;
        }
        let inside = merged
            .get(range_index)
            .is_some_and(|(start, end)| index >= *start && index < *end);
        if inside {
            for _ in 0..ch.len_utf8() {
                masked.push(' ');
            }
        } else {
            masked.push(ch);
        }
    }
    masked
}

fn detect_markdown_candidates(line: &str) -> MarkdownScan {
    let mut candidates = Vec::new();
    if !line.contains("](") {
        return MarkdownScan {
            candidates,
            masked_line: None,
        };
    }
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut openings: Vec<(usize, bool)> = Vec::new();
    let mut masked_ranges: Vec<(usize, usize)> = Vec::new();
    let mut position = 0usize;
    while position < chars.len() {
        let (_, ch) = chars[position];
        if ch == '\\' {
            if chars
                .get(position + 1)
                .is_some_and(|(_, next)| is_escapable_markdown_punctuation(*next))
            {
                position += 2;
                continue;
            }
            position += 1;
            continue;
        }
        if ch == '[' || (ch == '!' && chars.get(position + 1).is_some_and(|(_, c)| *c == '[')) {
            let is_image = ch == '!';
            let bracket_position = if is_image { position + 1 } else { position };
            openings.push((chars[bracket_position].0, is_image));
            position = bracket_position + 1;
            continue;
        }
        if ch != ']' {
            position += 1;
            continue;
        }
        let opening = openings.pop();
        let next_is_paren = chars.get(position + 1).is_some_and(|(_, c)| *c == '(');
        if !next_is_paren {
            position += 1;
            continue;
        }
        let Some((opening_start, is_image)) = opening else {
            position += 1;
            continue;
        };
        let preceded_by_separator = line[..opening_start]
            .chars()
            .next_back()
            .is_some_and(|previous| previous == '\\' || previous == '/');
        if preceded_by_separator {
            position += 1;
            continue;
        }
        let open_paren_index = chars[position + 1].0;
        let Some(destination) = read_markdown_destination(line, open_paren_index) else {
            position += 1;
            continue;
        };
        let written = &line[destination.start..destination.end];
        let href = unescape_markdown_destination(written);
        let mut readings = Vec::new();
        if let Some(parsed) = parse_markdown_target(&href) {
            // A range-shaped destination may also be a literal file name; try
            // that file before splitting the range suffix off.
            let query_stripped =
                path_query_index(&href).map_or(href.as_str(), |index| &href[..index]);
            if split_colon_range_suffix(query_stripped).is_some() {
                readings.push((query_stripped.to_string(), None, None));
            }
            readings.push(parsed);
        }
        // `src\#a.md` may be a Windows folder or an escaped `#`; try the
        // literal reading when the unescaped one names no file.
        if href != written && !written.contains('/') {
            if let Some(parsed) = parse_markdown_target(written) {
                if !readings.contains(&parsed) {
                    readings.push(parsed);
                }
            }
        }
        if !readings.is_empty() {
            candidates.push(MarkdownCandidate {
                start: opening_start,
                readings,
            });
        }
        while masked_ranges
            .last()
            .is_some_and(|(range_start, _)| *range_start >= opening_start)
        {
            masked_ranges.pop();
        }
        masked_ranges.push((opening_start, destination.closing_index + 1));
        position = chars
            .iter()
            .position(|(char_index, _)| *char_index > destination.closing_index)
            .unwrap_or(chars.len());
        if !is_image {
            openings.clear();
        }
    }
    let masked_line = (!masked_ranges.is_empty()).then(|| mask_ranges(line, &masked_ranges));
    MarkdownScan {
        candidates,
        masked_line,
    }
}

// --- Windows paths ---------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawPathLink {
    path: String,
    line: Option<u64>,
    column: Option<u64>,
    start: usize,
}

fn parse_positive_position(digits: &str) -> Option<Option<u64>> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(
        digits
            .parse::<u64>()
            .ok()
            .filter(|value| *value > 0 && *value <= MAX_SAFE_POSITION),
    )
}

fn is_unicode_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn is_windows_path_char(ch: char) -> bool {
    if ch.is_whitespace() {
        return false;
    }
    if ch.is_alphanumeric() || is_unicode_mark(ch) {
        return true;
    }
    matches!(
        ch,
        '_' | '.'
            | '~'
            | '-'
            | '/'
            | '\\'
            | '%'
            | '+'
            | '@'
            | '('
            | ')'
            | '['
            | ']'
            | '\u{30FB}'
            | '\u{FF65}'
            | '\u{301C}'
            | '\u{FF5E}'
    )
}

fn is_path_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || is_unicode_mark(ch) || matches!(ch, '_' | '.' | '-' | '/' | '\\')
}

fn parse_paren_location_content(content: &str) -> Option<(Option<u64>, Option<u64>)> {
    let parse_range = |part: &str| -> Option<Option<u64>> {
        let mut pieces = part.split('-');
        let first = pieces.next()?.trim();
        let start = parse_positive_position(first)?;
        if let Some(second) = pieces.next() {
            parse_positive_position(second.trim())?;
            if pieces.next().is_some() {
                return None;
            }
        }
        Some(start)
    };
    let parts: Vec<&str> = content.split(',').map(str::trim).collect();
    match parts.as_slice() {
        [only] => Some((parse_range(only)?, None)),
        [line, column] => Some((parse_range(line)?, parse_range(column)?)),
        [line, column, range_line, range_column] => {
            parse_range(range_line)?;
            parse_range(range_column)?;
            Some((parse_range(line)?, parse_range(column)?))
        }
        _ => None,
    }
}

fn split_trailing_paren_location(raw: &str) -> Option<(&str, Option<u64>, Option<u64>)> {
    if !raw.ends_with(')') {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut depth = 0usize;
    let mut open = None;
    let mut index = bytes.len();
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                if depth == 0 {
                    open = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let open = open?;
    let content = &raw[open + 1..raw.len() - 1];
    let (line, column) = parse_paren_location_content(content)?;
    let path = &raw[..open];
    (!path.is_empty()).then_some((path, line, column))
}

fn previous_char(text: &str, index: usize) -> Option<char> {
    text[..index].chars().next_back()
}

fn unc_segment_len(text: &str) -> Option<usize> {
    let mut length = 0usize;
    for (index, ch) in text.char_indices() {
        if ch.is_alphanumeric() || is_unicode_mark(ch) || matches!(ch, '_' | '.' | '-' | '$') {
            length = index + ch.len_utf8();
        } else {
            break;
        }
    }
    (length > 0).then_some(length)
}

fn unc_root_len(rest: &str) -> Option<usize> {
    let separator = rest.chars().next()?;
    if separator != '\\' && separator != '/' {
        return None;
    }
    let body = &rest[2..];
    let server_len = unc_segment_len(body)?;
    let after_server = &body[server_len..];
    if !after_server.starts_with(separator) {
        return None;
    }
    let share_body = &after_server[1..];
    let share_len = unc_segment_len(share_body)?;
    let after_share = &share_body[share_len..];
    let root_len = 2 + server_len + 1 + share_len;
    if after_share.starts_with(separator) {
        Some(root_len + 1)
    } else if after_share.is_empty() {
        Some(root_len)
    } else {
        None
    }
}

fn verbatim_unc_len(after: &str) -> Option<usize> {
    let body = after.strip_prefix("UNC\\")?;
    let server_len = unc_segment_len(body)?;
    let after_server = &body[server_len..];
    if !after_server.starts_with('\\') {
        return None;
    }
    let share_body = &after_server[1..];
    let share_len = unc_segment_len(share_body)?;
    let after_share = &share_body[share_len..];
    let length = 4 + server_len + 1 + share_len;
    if after_share.starts_with('\\') {
        Some(length + 1)
    } else {
        None
    }
}

/// The length of a Windows path root at `index`, or `None` when the text at
/// `index` does not start one. Drives require a non-word character before
/// them so `psql:/a.sql` is not read as drive `l:`.
fn windows_root_at(line: &str, index: usize) -> Option<usize> {
    let rest = &line[index..];
    let previous = previous_char(line, index);
    if let Some(after) = rest.strip_prefix("\\\\?\\") {
        if after.len() >= 3
            && after.as_bytes()[0].is_ascii_alphabetic()
            && after.as_bytes()[1] == b':'
            && matches!(after.as_bytes()[2], b'/' | b'\\')
        {
            return Some(7);
        }
        return verbatim_unc_len(after).map(|length| 4 + length);
    }
    if rest.starts_with("\\\\") || rest.starts_with("//") {
        if previous
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '/' | '\\' | ':'))
        {
            return None;
        }
        return unc_root_len(rest);
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        if previous.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
            return None;
        }
        return Some(3);
    }
    if rest.starts_with(".\\") || rest.starts_with("..\\") || rest.starts_with("~\\") {
        if previous.is_some_and(is_path_word_char) {
            return None;
        }
        return Some(if rest.starts_with("..\\") { 3 } else { 2 });
    }
    if bytes.len() >= 3
        && matches!(bytes[0], b'C' | b'F' | b'J' | b'Q')
        && bytes[1] == b'#'
        && matches!(bytes[2], b'/' | b'\\')
    {
        if previous.is_some_and(is_path_word_char) {
            return None;
        }
        return Some(3);
    }
    None
}

fn is_folder_group_content(content: &str) -> bool {
    !content.is_empty()
        && content.chars().all(|ch| {
            !ch.is_whitespace()
                && (is_windows_path_char(ch) || matches!(ch, '=' | '$' | '#' | '{' | '}'))
        })
}

fn match_windows_paren_group(line: &str, open: usize) -> Option<usize> {
    let mut cursor = open + 1;
    let mut depth = 1usize;
    while cursor < line.len() {
        let ch = line[cursor..].chars().next()?;
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let content = &line[open + 1..cursor];
                    if parse_paren_location_content(content).is_some()
                        || is_folder_group_content(content)
                    {
                        return Some(cursor + 1);
                    }
                    return None;
                }
            }
            '\n' | '\r' => return None,
            _ => {}
        }
        cursor += ch.len_utf8();
    }
    None
}

fn match_windows_bracket_group(line: &str, open: usize) -> Option<usize> {
    let mut cursor = open + 1;
    let mut depth = 1usize;
    while cursor < line.len() {
        let ch = line[cursor..].chars().next()?;
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    let content = &line[open + 1..cursor];
                    let allowed = !content.is_empty()
                        && content.chars().all(|c| {
                            c.is_alphanumeric()
                                || matches!(c, '_' | '-' | '=' | '.' | '$' | '{' | '}' | '[' | ']')
                        });
                    return allowed.then_some(cursor + 1);
                }
            }
            other
                if other.is_alphanumeric()
                    || matches!(other, '_' | '-' | '=' | '.' | '$' | '{' | '}') => {}
            _ => return None,
        }
        cursor += ch.len_utf8();
    }
    None
}

fn match_windows_brace_group(line: &str, open: usize) -> Option<usize> {
    let previous = line[..open].chars().next_back();
    if previous != Some('/') && previous != Some('\\') {
        return None;
    }
    let mut cursor = open + 1;
    while cursor < line.len() {
        let ch = line[cursor..].chars().next()?;
        if ch == '}' {
            let content = &line[open + 1..cursor];
            let valid = !content.is_empty()
                && content
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '$' | '_' | '.'));
            let next_ok = line[cursor + 1..]
                .chars()
                .next()
                .is_some_and(|c| matches!(c, '/' | '\\' | '.'));
            return (valid && next_ok).then_some(cursor + 1);
        }
        if !(ch.is_alphanumeric() || matches!(ch, '-' | '$' | '_' | '.')) {
            return None;
        }
        cursor += ch.len_utf8();
    }
    None
}

fn scan_windows_path_body(line: &str, start: usize) -> usize {
    let mut index = start;
    while index < line.len() {
        let Some(ch) = line[index..].chars().next() else {
            break;
        };
        match ch {
            '(' => match match_windows_paren_group(line, index) {
                Some(end) => index = end,
                None => break,
            },
            '[' => match match_windows_bracket_group(line, index) {
                Some(end) => index = end,
                None => break,
            },
            '{' => match match_windows_brace_group(line, index) {
                Some(end) => index = end,
                None => break,
            },
            '#' => {
                let before = &line[..index];
                let language = before
                    .chars()
                    .next_back()
                    .is_some_and(|c| matches!(c, 'C' | 'F' | 'J' | 'Q'))
                    && before.as_bytes()[..before.len() - 1]
                        .last()
                        .is_some_and(|byte| matches!(byte, b'/' | b'\\'));
                let separator_after = line[index + 1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c == '/' || c == '\\');
                if language && separator_after {
                    index += 1;
                } else {
                    break;
                }
            }
            other if is_windows_path_char(other) => index += other.len_utf8(),
            _ => break,
        }
    }
    index
}

fn trim_windows_candidate(raw: &str) -> &str {
    let mut end = raw.len();
    while end > 0 {
        let Some(ch) = raw[..end].chars().next_back() else {
            break;
        };
        let trim = match ch {
            ',' | ';' | ':' | '"' | '\'' | '.' => true,
            ')' => {
                raw[..end].chars().filter(|c| *c == ')').count()
                    > raw[..end].chars().filter(|c| *c == '(').count()
            }
            ']' => {
                raw[..end].chars().filter(|c| *c == ']').count()
                    > raw[..end].chars().filter(|c| *c == '[').count()
            }
            '}' => {
                raw[..end].chars().filter(|c| *c == '}').count()
                    > raw[..end].chars().filter(|c| *c == '{').count()
            }
            _ => false,
        };
        if !trim {
            break;
        }
        end -= ch.len_utf8();
    }
    &raw[..end]
}

/// The byte length of a range separator: an ASCII hyphen or the en dash agents
/// print in `path:42–64`.
fn range_dash_len(bytes: &[u8], index: usize) -> Option<usize> {
    match bytes.get(index) {
        Some(b'-') => Some(1),
        Some(0xE2)
            if bytes.get(index + 1) == Some(&0x80) && bytes.get(index + 2) == Some(&0x93) =>
        {
            Some(3)
        }
        _ => None,
    }
}

fn line_hash_fragment_at(rest: &str) -> Option<(Option<u64>, Option<u64>, usize)> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'#') {
        return None;
    }
    let mut index = 1;
    if !matches!(bytes.get(index), Some(b'L' | b'l')) {
        return None;
    }
    index += 1;
    let digits_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digits_start {
        return None;
    }
    let line = parse_positive_position(&rest[digits_start..index]).flatten();
    let mut column = None;
    if matches!(bytes.get(index), Some(b'C' | b'c')) {
        index += 1;
        let column_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index > column_start {
            column = parse_positive_position(&rest[column_start..index]).flatten();
        }
    }
    if let Some(dash_len) = range_dash_len(bytes, index) {
        let mut cursor = index + dash_len;
        if matches!(bytes.get(cursor), Some(b'L' | b'l')) {
            cursor += 1;
        }
        let range_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > range_start {
            if matches!(bytes.get(cursor), Some(b'C' | b'c')) {
                let mut column_cursor = cursor + 1;
                let column_start = column_cursor;
                while column_cursor < bytes.len() && bytes[column_cursor].is_ascii_digit() {
                    column_cursor += 1;
                }
                if column_cursor > column_start {
                    cursor = column_cursor;
                }
            }
            index = cursor;
        }
    }
    if rest[index..]
        .chars()
        .next()
        .is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '#')
    {
        return None;
    }
    Some((line, column, index))
}

fn colon_location_at(rest: &str) -> Option<(Option<u64>, Option<u64>, usize)> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b':') {
        return None;
    }
    let mut index = 1;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 1 {
        return None;
    }
    let line = parse_positive_position(&rest[1..index]).flatten();
    let mut column = None;
    let mut consumed = index;
    if bytes.get(index) == Some(&b':') {
        let mut end = index + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end > index + 1 {
            column = parse_positive_position(&rest[index + 1..end]).flatten();
            consumed = end;
        }
    }
    if let Some(dash_len) = range_dash_len(bytes, consumed) {
        let mut cursor = consumed + dash_len;
        let range_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > range_start {
            if bytes.get(cursor) == Some(&b':') {
                let mut end = cursor + 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end > cursor + 1 {
                    cursor = end;
                }
            }
            consumed = cursor;
        }
    }
    if rest[consumed..]
        .chars()
        .next()
        .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
    {
        return None;
    }
    Some((line, column, consumed))
}

fn windows_suffix_at(line: &str, end: usize) -> (Option<u64>, Option<u64>) {
    let rest = &line[end..];
    if let Some((line_number, column, _)) = line_hash_fragment_at(rest) {
        return (line_number, column);
    }
    if let Some((line_number, column, _)) = colon_location_at(rest) {
        return (line_number, column);
    }
    (None, None)
}

fn zh_cn_powershell_column(rest_after_path: &str) -> Option<u64> {
    let bytes = rest_after_path.as_bytes();
    if bytes.first() != Some(&b':') {
        return None;
    }
    let mut index = 1;
    while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
        index += 1;
    }
    if index == 1 {
        return None;
    }
    let tail = rest_after_path[index..].strip_prefix(" 字符: ")?;
    let digits_len = tail
        .as_bytes()
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits_len == 0
        || tail[digits_len..]
            .chars()
            .next()
            .is_some_and(|ch| !ch.is_whitespace())
    {
        return None;
    }
    parse_positive_position(&tail[..digits_len]).flatten()
}

fn is_absolute_node_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

/// Local-path scanning can start inside a URL (`https://host/C:\repo\a.cs`).
/// Skip any Windows candidate that belongs to a URI scheme.
fn is_inside_uri_scheme(line: &str, start: usize, candidate: &str) -> bool {
    if candidate.contains("://") {
        return true;
    }
    let follows_scheme_slashes = line[..start].ends_with("://");
    if !follows_scheme_slashes && !candidate.starts_with("//") {
        let token_start = line[..start]
            .char_indices()
            .rev()
            .find(|(_, ch)| ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '<' | '"' | '\''))
            .map_or(0, |(index, ch)| index + ch.len_utf8());
        return line[token_start..start].contains("://");
    }
    let colon_index = if follows_scheme_slashes {
        start.saturating_sub(3)
    } else {
        start.saturating_sub(1)
    };
    if !line[colon_index..].starts_with(':') {
        return false;
    }
    let before_colon = line[..colon_index]
        .trim_end_matches(|ch: char| ch.is_ascii_digit() || matches!(ch, '+' | '.' | '-'));
    before_colon
        .chars()
        .next_back()
        .is_some_and(|ch| ch.is_ascii_alphabetic())
}

#[derive(Debug)]
struct TimestampPathCandidate {
    path: String,
    line: Option<u64>,
    column: Option<u64>,
    start: usize,
    end: usize,
}

fn timestamp_path_candidates(line: &str) -> Vec<TimestampPathCandidate> {
    timestamp_path_regex()
        .captures_iter(line)
        .filter_map(|caps| {
            let matched = caps.get(0)?;
            let path_match = caps.name("path")?;
            let path = path_match.as_str();
            if is_inside_uri_scheme(line, matched.start(), path) {
                return None;
            }
            Some(TimestampPathCandidate {
                path: path.to_string(),
                line: caps.name("line").and_then(|m| m.as_str().parse().ok()),
                column: caps.name("column").and_then(|m| m.as_str().parse().ok()),
                start: matched.start(),
                end: matched.end(),
            })
        })
        .collect()
}

fn strip_matching_quotes(text: &str) -> Option<&str> {
    let first = text.chars().next()?;
    let last = text.chars().next_back()?;
    if text.len() < 2 || first != last || !matches!(first, '"' | '\'' | '`') {
        return None;
    }
    Some(&text[first.len_utf8()..text.len() - last.len_utf8()])
}

fn explicit_location_suffix(raw: &str) -> Option<(&str, Option<u64>, Option<u64>)> {
    let trimmed = raw.trim().trim_end_matches(':');
    if let Some((path, line_number, column)) = split_trailing_paren_location(trimmed) {
        return Some((path, line_number, column));
    }
    for (index, ch) in trimmed.char_indices().rev() {
        if ch != ':' {
            continue;
        }
        let Some((line_number, column, consumed)) = colon_location_at(&trimmed[index..]) else {
            continue;
        };
        if line_number.is_some() && index + consumed == trimmed.len() {
            return Some((&trimmed[..index], line_number, column));
        }
    }
    None
}

fn resolve_path_with_line(
    context: &LinkContext<'_>,
    raw: &str,
    line_number: Option<u64>,
    source: &str,
) -> Option<FileLink> {
    let candidate = raw.trim();
    if candidate.is_empty() {
        return None;
    }
    for attempt in [strip_matching_quotes(candidate), Some(candidate)]
        .into_iter()
        .flatten()
    {
        if let Some(link) = context.resolved(attempt, line_number, None, source) {
            return Some(link);
        }
    }
    let mut end = candidate.len();
    while end > 0 {
        let ch = candidate[..end].chars().next_back()?;
        if !matches!(ch, ':' | ',' | ';' | '.' | ')' | ']' | '}' | '"' | '\'') {
            break;
        }
        end -= ch.len_utf8();
        let trimmed = candidate[..end].trim_end();
        if trimmed.is_empty() {
            break;
        }
        for attempt in [strip_matching_quotes(trimmed), Some(trimmed)]
            .into_iter()
            .flatten()
        {
            if let Some(link) = context.resolved(attempt, line_number, None, source) {
                return Some(link);
            }
        }
    }
    None
}

fn windows_path_groups(line: &str) -> Vec<Vec<RawPathLink>> {
    let mut groups = Vec::new();
    let mut index = 0usize;
    while index < line.len() {
        let Some(ch) = line[index..].chars().next() else {
            break;
        };
        let Some(root_len) = windows_root_at(line, index) else {
            index += ch.len_utf8();
            continue;
        };
        let body_start = index + root_len;
        let first_end = if body_start < line.len() {
            scan_windows_path_body(line, body_start)
        } else {
            body_start
        };
        if first_end == body_start {
            index += ch.len_utf8();
            continue;
        }
        let first_raw = trim_windows_candidate(&line[index..first_end]);
        if first_raw.is_empty() || is_inside_uri_scheme(line, index, first_raw) {
            index = first_end.max(index + ch.len_utf8());
            continue;
        }
        let mut ends = vec![first_end];
        let mut current_end = first_end;
        let mut words = 0usize;
        while words < MAX_SPACED_WORDS && current_end < line.len() {
            if !line[current_end..].starts_with(' ') {
                break;
            }
            let token_start = current_end + 1;
            if token_start >= line.len() || windows_root_at(line, token_start).is_some() {
                break;
            }
            let Some(token_first) = line[token_start..].chars().next() else {
                break;
            };
            if token_first == '-'
                || matches!(
                    token_first,
                    ')' | ']' | '}' | '"' | '\'' | '<' | '>' | '|' | ','
                )
            {
                break;
            }
            let token_end = scan_windows_path_body(line, token_start);
            if token_end == token_start || line[token_start..token_end].contains("://") {
                break;
            }
            current_end = token_end;
            ends.push(current_end);
            words += 1;
        }
        let mut group = Vec::new();
        for end in ends {
            let raw = trim_windows_candidate(&line[index..end]);
            if raw.is_empty() || is_inside_uri_scheme(line, index, raw) {
                continue;
            }
            if let Some((path, line_number, column)) = split_trailing_paren_location(raw) {
                group.push(RawPathLink {
                    path: path.to_string(),
                    line: line_number,
                    column,
                    start: index,
                });
            } else {
                let suffix_start = index + raw.len();
                let (line_number, mut column) = windows_suffix_at(line, suffix_start);
                if column.is_none() && line_number.is_some() && line[..index].ends_with("所在位置 ")
                {
                    column = zh_cn_powershell_column(&line[suffix_start..]);
                }
                group.push(RawPathLink {
                    path: raw.to_string(),
                    line: line_number,
                    column,
                    start: index,
                });
            }
        }
        if !group.is_empty() {
            groups.push(group);
        }
        index = first_end.max(index + ch.len_utf8());
    }
    groups
}

// --- Git stat, numstat and summary lines -----------------------------------

fn git_summary_similarity_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r" \([0-9]+%\)$").expect("git summary similarity regex"))
}

fn git_numstat_prefix_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^((?:-|[0-9]+)[\t ]+)(?:-|[0-9]+)[\t ]+").expect("git numstat prefix regex")
    })
}

fn git_summary_mode_prefix_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^ (?:(?:create|delete) mode [0-9]{6}|mode change [0-9]{6} => [0-9]{6}) ")
            .expect("git summary mode prefix regex")
    })
}

fn git_stat_suffix_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^ \| +(?:[0-9]+(?: [+-]*)?|Bin(?: .*)?)$").expect("git stat suffix regex")
    })
}

fn read_git_path_field(line_text: &str) -> Option<(usize, &str)> {
    if let Some(prefix) = git_numstat_prefix_regex().find(line_text) {
        let start = prefix.end();
        return (start < line_text.len()).then_some((start, &line_text[start..]));
    }
    let line = line_text.trim_end();
    if let Some(prefix) = [" rename ", " copy "]
        .into_iter()
        .find(|prefix| line.starts_with(prefix))
    {
        let similarity = git_summary_similarity_regex().find(line)?;
        return Some((prefix.len(), &line[prefix.len()..similarity.start()]));
    }
    if let Some(prefix) = git_summary_mode_prefix_regex().find(line) {
        return Some((prefix.end(), &line[prefix.end()..]));
    }
    let bar = line.rfind(" | ")?;
    if line.starts_with(' ') && bar > 1 && git_stat_suffix_regex().is_match(&line[bar..]) {
        return Some((1, line[1..bar].trim_end()));
    }
    None
}

fn is_untabbed_numstat_row(line_text: &str) -> bool {
    let Some(captures) = git_numstat_prefix_regex().captures(line_text) else {
        return false;
    };
    let matched = captures.get(0).map_or("", |matched| matched.as_str());
    let first = captures.get(1).map_or("", |capture| capture.as_str());
    !matched.contains('\t') && (first.len() % 8 != 0 || matched.len() % 8 != 0)
}

fn git_path_text(path: &str) -> String {
    if path.starts_with("~/") || path.starts_with("~\\") {
        format!("./{path}")
    } else {
        path.to_string()
    }
}

fn git_single_path_candidates(line_text: &str) -> Vec<String> {
    if is_untabbed_numstat_row(line_text) {
        return Vec::new();
    }
    let Some((_, field)) = read_git_path_field(line_text) else {
        return Vec::new();
    };
    if field.starts_with(".../") {
        return Vec::new();
    }
    let link = |offset: usize| git_path_text(&field[offset..]);
    let Some(arrow) = field.find(" => ") else {
        return vec![link(0)];
    };
    if arrow == 0
        || arrow + 4 == field.len()
        || git_summary_mode_prefix_regex().is_match(line_text)
        || field.contains('{')
        || field.contains('}')
        || field.contains('"')
        || Some(arrow) != field.rfind(" => ")
    {
        return Vec::new();
    }
    let destination = link(arrow + 4);
    if line_text.starts_with(" rename ") || line_text.starts_with(" copy ") {
        vec![destination]
    } else {
        vec![link(0), destination]
    }
}

fn closes_before_boundary(field: &str, close: usize) -> bool {
    close + 1 == field.len() || field.as_bytes().get(close + 1) == Some(&b'/')
}

fn rename_braces(field: &str) -> Option<(usize, usize, usize)> {
    let mut unclosed: Vec<usize> = Vec::new();
    let mut close_by_open: HashMap<usize, usize> = HashMap::new();
    let mut closes: Vec<usize> = Vec::new();
    let mut unopened_closes: Vec<usize> = Vec::new();
    let mut arrows: Vec<(usize, usize, bool)> = Vec::new();
    let mut open: Option<usize> = None;
    let mut index = 0usize;
    while index < field.len() {
        let ch = field[index..].chars().next()?;
        if ch == '{' {
            unclosed.push(index);
            if index == 0 || field.as_bytes()[index - 1] == b'/' {
                open = Some(index);
            }
        } else if ch == '}' {
            closes.push(index);
            match unclosed.pop() {
                Some(opened) => {
                    close_by_open.insert(opened, index);
                }
                None => unopened_closes.push(index),
            }
        } else if let Some(current_open) = open {
            if field[index..].starts_with(" => ") {
                let nested = unclosed.last().copied() != Some(current_open);
                arrows.push((current_open, index, nested));
            }
        }
        index += ch.len_utf8();
    }
    let mut found: Option<(usize, usize, usize)> = None;
    for &(open, arrow, nested) in &arrows {
        let mut close = close_by_open
            .get(&open)
            .map_or(-1isize, |value| *value as isize);
        let paired = close != -1 && closes_before_boundary(field, close as usize);
        if paired && ((close as usize) < arrow || nested) {
            continue;
        }
        if !paired {
            let candidates = if close != -1 && (close as usize) < arrow {
                &unopened_closes
            } else {
                &closes
            };
            match candidates
                .iter()
                .copied()
                .find(|&candidate| candidate > arrow && closes_before_boundary(field, candidate))
            {
                Some(candidate) => close = candidate as isize,
                None => return found,
            }
        }
        if found.is_some() {
            return None;
        }
        found = Some((open, arrow, close as usize));
    }
    found
}

fn git_brace_rename_candidate(line_text: &str) -> Option<String> {
    if !line_text.contains(" => ") {
        return None;
    }
    let (_, field) = read_git_path_field(line_text)?;
    let (open, arrow, close) = rename_braces(field)?;
    let prefix = &field[..open];
    if prefix.starts_with(".../") {
        return None;
    }
    let suffix = &field[close + 1..];
    let new_side = if arrow + 4 <= close {
        &field[arrow + 4..close]
    } else {
        ""
    };
    let combined = format!("{prefix}{new_side}{suffix}");
    let mut collapsed = String::with_capacity(combined.len());
    let mut previous_slash = false;
    for ch in combined.chars() {
        if ch == '/' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        collapsed.push(ch);
    }
    let path = collapsed.strip_prefix('/').unwrap_or(&collapsed);
    if path.is_empty() || path.ends_with('/') {
        return None;
    }
    Some(git_path_text(path))
}

fn line_links(line: &str, context: &LinkContext<'_>) -> Vec<FileLink> {
    let mut links = Vec::new();
    // Markdown destinations own their label, destination, and syntax, so the
    // rest of the scan runs on a copy where each link is blanked out.
    let markdown = detect_markdown_candidates(line);
    for candidate in &markdown.candidates {
        let _ = candidate.start;
        for (path, line_number, column) in &candidate.readings {
            if let Some(link) = context.resolved(path, *line_number, *column, line) {
                links.push(link);
                break;
            }
        }
    }
    let original_scan_line = markdown.masked_line.as_deref().unwrap_or(line);
    let timestamp_candidates = timestamp_path_candidates(original_scan_line);
    let masked_timestamp_line = (!timestamp_candidates.is_empty()).then(|| {
        let ranges: Vec<(usize, usize)> = timestamp_candidates
            .iter()
            .map(|candidate| (candidate.start, candidate.end))
            .collect();
        mask_ranges(original_scan_line, &ranges)
    });
    let scan_line = masked_timestamp_line
        .as_deref()
        .unwrap_or(original_scan_line);
    let remote = remote_target_ranges(original_scan_line);
    let blocked = |start: usize| {
        remote
            .iter()
            .any(|(from, to)| start >= *from && start < *to)
    };
    for candidate in &timestamp_candidates {
        if blocked(candidate.start) {
            continue;
        }
        if let Some(link) =
            context.resolved(&candidate.path, candidate.line, candidate.column, line)
        {
            links.push(link);
        }
    }
    let mut prefix_paths: HashSet<String> = HashSet::new();
    for caps in pip_requirement_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if blocked(matched.start()) {
            continue;
        }
        let Some(path_match) = caps.name("path") else {
            continue;
        };
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = context.resolved(path_match.as_str(), line_number, None, line) {
            prefix_paths.insert(link.path.clone());
            links.push(link);
        }
    }
    for caps in git_config_line_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if blocked(matched.start()) {
            continue;
        }
        let Some(path_match) = caps.name("path") else {
            continue;
        };
        let raw_path = path_match.as_str().trim_end();
        if let Some((base, line_number, column)) = explicit_location_suffix(raw_path) {
            if let Some(link) = context.resolved(base, line_number, column, line) {
                prefix_paths.insert(link.path.clone());
                links.push(link);
            }
            continue;
        }
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = resolve_path_with_line(context, raw_path, line_number, line) {
            prefix_paths.insert(link.path.clone());
            links.push(link);
        }
    }
    for caps in node_stack_frame_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if blocked(matched.start()) {
            continue;
        }
        let Some(path_match) = caps.name("path") else {
            continue;
        };
        let path = path_match.as_str();
        if !is_absolute_node_path(path) || path.contains("://") {
            continue;
        }
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = context.resolved(path, line_number, column, line) {
            links.push(link);
        }
    }
    // A compiler can print a path with spaces without quoting it. Try the
    // words before a `line:column` from the left, so the longest suffix that
    // names a real file wins and a leading tool name is dropped.
    for caps in line_column_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        let prefix = &scan_line[..matched.start()];
        let words = words_with_offsets(prefix);
        if words.len() > MAX_SPACED_WORDS {
            continue;
        }
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        for start in 0..words.len() {
            if blocked(words[start].0) {
                continue;
            }
            let candidate = join_words(&words[start..]);
            let candidate = candidate.trim_end_matches(':');
            if let Some(link) = context.resolved(candidate, line_number, column, line) {
                links.push(link);
                break;
            }
        }
    }
    // `path.ext:line[:column]` and `path.ext#Lline`. rg and grep print a
    // relative path with an unquoted spaced first folder (`My Docs/a.txt:1:hello`),
    // so grow left across the words that lead to the printed path.
    for caps in suffix_regex().captures_iter(scan_line) {
        let Some(path_match) = caps.name("path") else {
            continue;
        };
        let path = path_match.as_str();
        let line_number = caps
            .name("line")
            .or_else(|| caps.name("hash_line"))
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let prefix = &scan_line[..path_match.start()];
        let mut candidates: Vec<(usize, String)> = Vec::new();
        if prefix.is_empty() || prefix.ends_with(char::is_whitespace) {
            if let Some(start) = grow_left_spaced_path(scan_line, path_match.start()) {
                candidates.push((
                    start,
                    format!("{}{path}", &scan_line[start..path_match.start()]),
                ));
            }
        }
        if let Some(start) = grow_left_route_folder(scan_line, path_match.start()) {
            candidates.push((
                start,
                format!("{}{path}", &scan_line[start..path_match.start()]),
            ));
        }
        candidates.push((path_match.start(), path.to_string()));
        for (offset, candidate) in candidates {
            if blocked(offset) {
                continue;
            }
            if let Some(link) = context.resolved(&candidate, line_number, column, line) {
                links.push(link);
                break;
            }
        }
    }
    // R prints `path.R#line` in traceback frames, sourced errors, and the
    // browser. A letter, digit, `_`, or `#` after the number means it was not
    // a line reference (for example `sales.R#4abc` or `sales.R#4#L2`).
    for caps in r_source_reference_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if scan_line[matched.end()..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '#')
        {
            continue;
        }
        let Some(path_match) = caps.name("path") else {
            continue;
        };
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let prefix = &scan_line[..path_match.start()];
        let mut candidates: Vec<(usize, String)> = Vec::new();
        if prefix.is_empty() || prefix.ends_with(char::is_whitespace) {
            if let Some(start) = grow_left_spaced_path(scan_line, path_match.start()) {
                candidates.push((
                    start,
                    format!(
                        "{}{}",
                        &scan_line[start..path_match.start()],
                        path_match.as_str()
                    ),
                ));
            }
        }
        if let Some(start) = grow_left_route_folder(scan_line, path_match.start()) {
            candidates.push((
                start,
                format!(
                    "{}{}",
                    &scan_line[start..path_match.start()],
                    path_match.as_str()
                ),
            ));
        }
        candidates.push((path_match.start(), path_match.as_str().to_string()));
        for (offset, candidate) in candidates {
            if blocked(offset) {
                continue;
            }
            if let Some(link) = context.resolved(&candidate, line_number, None, line) {
                links.push(link);
                break;
            }
        }
    }
    for caps in erlang_stack_frame_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if blocked(matched.start()) {
            continue;
        }
        let path = caps.name("path").map(|m| m.as_str()).unwrap_or("");
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = context.resolved(path, line_number, None, line) {
            links.push(link);
        }
    }
    for caps in erlang_file_tuple_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if blocked(matched.start()) {
            continue;
        }
        let path = caps.name("path").map(|m| m.as_str()).unwrap_or("");
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = context.resolved(path, line_number, None, line) {
            links.push(link);
        }
    }
    for caps in paren_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        let path_start = matched.start();
        if blocked(path_start) {
            continue;
        }
        let path = caps.name("path").map(|m| m.as_str()).unwrap_or("");
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let mut candidates: Vec<(usize, String)> = Vec::new();
        if let Some(start) = grow_left_route_folder(scan_line, path_start) {
            candidates.push((start, format!("{}{path}", &scan_line[start..path_start])));
        }
        candidates.push((path_start, path.to_string()));
        for (offset, candidate) in candidates {
            if blocked(offset) {
                continue;
            }
            if let Some(link) = context.resolved(&candidate, line_number, column, line) {
                links.push(link);
                break;
            }
        }
    }
    if let Some((path, line_number, column)) = verbatim_candidate(scan_line) {
        if let Some(link) = context.resolved(&path, line_number, column, line) {
            links.push(link);
        }
    }
    let mut owned_quoted_spans: Vec<(usize, usize)> = Vec::new();
    for caps in quoted_regex().captures_iter(scan_line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if blocked(matched.start()) {
            continue;
        }
        let path = caps.name("path").map(|m| m.as_str()).unwrap_or("");
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .or_else(|| caps.name("word_column"))
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = context.resolved(path, line_number, column, line) {
            owned_quoted_spans.push((matched.start(), matched.end()));
            links.push(link);
        }
    }
    for span in shell_quoted_spans(scan_line)
        .into_iter()
        .chain(curly_quoted_spans(scan_line))
    {
        if remote
            .iter()
            .any(|(from, to)| span.inner_start < *to && span.inner_end > *from)
        {
            continue;
        }
        if quoted_line_tail_regex().is_match(&scan_line[span.inner_end..])
            || erlang_line_tail_regex().is_match(&scan_line[span.inner_end..])
        {
            continue;
        }
        if prefix_paths.contains(&span.text) || !quoted_name_is_path_candidate(&span.text) {
            continue;
        }
        if let Some(link) = context.resolved(&span.text, None, None, line) {
            owned_quoted_spans.push((span.inner_start, span.inner_end));
            links.push(link);
        }
    }
    for (start, token) in bare_filename_tokens(scan_line) {
        if blocked(start) {
            continue;
        }
        if owned_quoted_spans
            .iter()
            .any(|(from, to)| start >= *from && start < *to)
        {
            continue;
        }
        let Some((path, line_number, column)) = bare_extensionless_filename_candidate(token) else {
            continue;
        };
        if prefix_paths.contains(path)
            || bare_token_inside_uri_scheme(scan_line, start)
            || is_inside_uri_scheme(scan_line, start, path)
        {
            continue;
        }
        if let Some(link) = context.resolved(path, line_number, column, line) {
            links.push(link);
        }
    }
    for group in windows_path_groups(scan_line) {
        for candidate in group {
            if blocked(candidate.start) {
                continue;
            }
            if let Some(link) =
                context.resolved(&candidate.path, candidate.line, candidate.column, line)
            {
                links.push(link);
                break;
            }
        }
    }
    for path in git_binary_files(scan_line) {
        if let Some(link) = context.resolved_in_repo(path, line) {
            links.push(link);
        }
    }
    for path in git_single_path_candidates(scan_line) {
        if let Some(link) = context.resolved_in_repo_exact(&path, line) {
            links.push(link);
        }
    }
    if let Some(path) = git_brace_rename_candidate(scan_line) {
        if let Some(link) = context.resolved_in_repo(&path, line) {
            links.push(link);
        }
    }
    links
}

fn resolved_in(
    raw: &str,
    line: Option<u64>,
    column: Option<u64>,
    base: &Path,
    source: &str,
) -> Option<FileLink> {
    resolved_path_in(raw.trim(), line, column, base, source)
}

fn resolved_exact_in(
    raw: &str,
    line: Option<u64>,
    column: Option<u64>,
    base: &Path,
    source: &str,
) -> Option<FileLink> {
    resolved_path_in(raw, line, column, base, source)
}

fn resolved_path_in(
    path: &str,
    line: Option<u64>,
    column: Option<u64>,
    base: &Path,
    source: &str,
) -> Option<FileLink> {
    if path.is_empty() || path.contains("://") || path.starts_with("http") {
        return None;
    }
    let target = PathBuf::from(path);
    let target = if target.is_absolute() {
        target
    } else {
        base.join(target.strip_prefix("./").unwrap_or(&target))
    };
    if !target.is_file() {
        return None;
    }
    let absolute = std::fs::canonicalize(&target).unwrap_or(target);
    let context: String = source.trim().chars().take(MAX_CONTEXT_CHARS).collect();
    Some(FileLink {
        path: path.to_string(),
        line,
        column,
        context,
        absolute,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("src/a.rs"), "fn main() {}\n").unwrap();
        root
    }

    #[test]
    fn a_line_and_column_suffix_becomes_a_link() {
        let root = project();
        let links = scan(["failed at src/a.rs:12:4: bad token"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "src/a.rs");
        assert_eq!(links[0].line, Some(12));
        assert_eq!(links[0].column, Some(4));
    }

    #[test]
    fn a_parenthesized_line_and_column_becomes_a_link() {
        let root = project();
        let links = scan(["failed at src/a.rs(12, 4): bad token"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "src/a.rs");
        assert_eq!(links[0].line, Some(12));
        assert_eq!(links[0].column, Some(4));
    }

    #[test]
    fn a_parenthesized_line_becomes_a_link() {
        let root = project();
        let links = scan(["see src/a.rs(7) for the guard"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].line, Some(7));
        assert_eq!(links[0].column, None);
    }

    #[test]
    fn a_parenthesized_call_to_a_missing_file_is_not_a_link() {
        let root = project();
        assert!(scan(["missing.rs(12, 4)"], root.path()).is_empty());
    }

    #[test]
    fn a_hash_l_suffix_and_a_quoted_line_become_links() {
        let root = project();
        let links = scan(
            [
                "src/a.rs#L7",
                "warning: \"src/a.rs\", line 9, column 2: unused",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert_eq!(links[0].path, "src/a.rs");
        assert_eq!((links[0].line, links[0].column), (Some(9), Some(2)));
        assert_eq!((links[1].line, links[1].column), (Some(7), None));
    }

    #[test]
    fn an_unquoted_path_with_spaces_is_a_link() {
        let root = project();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/a b.md"), "# b\n").unwrap();
        let links = scan(
            [
                "tool: docs/a b.md:12:3: warning",
                "docs/a b.md:12:3: warning",
            ],
            root.path(),
        );
        assert!(
            links.iter().any(|link| link.path == "docs/a b.md"
                && link.line == Some(12)
                && link.column == Some(3)),
            "{links:?}"
        );
    }

    #[test]
    fn line_ranges_open_at_the_first_position_and_stop_at_name_characters() {
        let root = project();
        std::fs::write(root.path().join("src/a.ts"), "x\n").unwrap();
        std::fs::create_dir_all(root.path().join("logs")).unwrap();
        std::fs::write(root.path().join("logs/app.log"), "x\n").unwrap();

        let line_range = scan(["see src/a.ts:12-20"], root.path());
        assert_eq!(line_range.len(), 1, "{line_range:?}");
        assert_eq!(
            (
                line_range[0].path.as_str(),
                line_range[0].line,
                line_range[0].column
            ),
            ("src/a.ts", Some(12), None)
        );

        let full_range = scan(["src/a.ts:12:5-18:10"], root.path());
        assert_eq!(full_range.len(), 1, "{full_range:?}");
        assert_eq!(
            (
                full_range[0].path.as_str(),
                full_range[0].line,
                full_range[0].column
            ),
            ("src/a.ts", Some(12), Some(5))
        );

        let date_name = scan(["logs/app.log:2026-12-29 started"], root.path());
        assert_eq!(date_name.len(), 1, "{date_name:?}");
        assert_eq!(
            (
                date_name[0].path.as_str(),
                date_name[0].line,
                date_name[0].column
            ),
            ("logs/app.log", Some(2026), None)
        );

        let bounded = scan(["src/a.ts:12:5-18:10text src/a.ts:12-20.txt"], root.path());
        assert_eq!(bounded.len(), 2, "{bounded:?}");
        assert!(bounded.iter().any(|link| link.path == "src/a.ts"
            && link.line == Some(12)
            && link.column == Some(5)));
        assert!(bounded
            .iter()
            .any(|link| link.path == "src/a.ts" && link.line == Some(12) && link.column.is_none()));
        assert!(!bounded
            .iter()
            .any(|link| link.path.ends_with(".txt") || link.path.ends_with("text")));
    }

    #[test]
    fn en_dash_line_ranges_open_at_the_first_position_in_text_and_markdown() {
        let root = project();
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("src/a.ts"), "x\n").unwrap();

        for line in [
            "see src/a.ts:12\u{2013}20",
            "see src/a.ts#L12\u{2013}L20",
            "[a](src/a.ts#L12-L20)",
            "[b](src/a.ts#L12\u{2013}L20)",
            "[c](src/a.ts:12-20)",
            "[d](src/a.ts:12\u{2013}20)",
        ] {
            let links = scan([line], root.path());
            assert_eq!(links.len(), 1, "{line}: {links:?}");
            assert_eq!(
                (links[0].path.as_str(), links[0].line),
                ("src/a.ts", Some(12)),
                "{line}"
            );
        }
        let columned = scan(["see src/a.ts:12:5\u{2013}18:10"], root.path());
        assert_eq!(columned.len(), 1, "{columned:?}");
        assert_eq!((columned[0].line, columned[0].column), (Some(12), Some(5)));
        assert_eq!(
            split_colon_location("src/a.ts:12\u{2013}20"),
            ("src/a.ts", Some(12), None)
        );
        assert_eq!(
            split_colon_location("C:12\u{2013}20"),
            ("C:12\u{2013}20", None, None),
            "a drive-like single letter stays whole"
        );

        for line in [
            "[f](src/a.ts:12:5-18:10)",
            "[g](src/a.ts:12:5\u{2013}18:10)",
        ] {
            let links = scan([line], root.path());
            assert_eq!(links.len(), 1, "{line}: {links:?}");
            assert_eq!(
                (links[0].path.as_str(), links[0].line, links[0].column),
                ("src/a.ts", Some(12), Some(5)),
                "{line}"
            );
        }

        let decoy = scan(["[e](src/a.ts#L12\u{2013}L20text)"], root.path());
        assert_eq!(decoy.len(), 1, "{decoy:?}");
        assert_eq!(
            decoy[0].line, None,
            "range text after the range is not a line"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_markdown_range_shaped_literal_file_wins_when_it_exists() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("src/a.ts"), "x\n").unwrap();
        std::fs::write(root.path().join("src/a.ts:12\u{2013}20"), "x\n").unwrap();
        std::fs::write(root.path().join("src/a.ts:12:5-18:10"), "x\n").unwrap();

        for line in ["[a](src/a.ts:12\u{2013}20)", "[b](src/a.ts:12:5-18:10)"] {
            let links = scan([line], root.path());
            assert_eq!(links.len(), 1, "{line}: {links:?}");
            assert_eq!(links[0].line, None, "{line}: {links:?}");
            assert_ne!(links[0].path, "src/a.ts", "{line}: {links:?}");
            assert!(
                root.path().join(&links[0].path).is_file(),
                "{line}: {links:?}"
            );
        }
    }

    #[test]
    fn a_spaced_filename_with_a_line_range_keeps_its_first_line() {
        let root = project();
        std::fs::write(root.path().join("src/my file.ts"), "x\n").unwrap();
        let links = scan(
            [
                "src/my file.ts:12-20",
                "src/my file.ts:12:5-18:10",
                "modified:   src/my file.ts:30-40",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 3, "{links:?}");
        assert!(links.iter().any(|link| link.path == "src/my file.ts"
            && link.line == Some(12)
            && link.column.is_none()));
        assert!(links.iter().any(|link| link.path == "src/my file.ts"
            && link.line == Some(12)
            && link.column == Some(5)));
        assert!(links.iter().any(|link| link.path == "src/my file.ts"
            && link.line == Some(30)
            && link.column.is_none()));
    }

    #[test]
    fn line_prefix_diagnostics_open_at_their_printed_line() {
        let root = project();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::write(root.path().join(".git/config"), "[core]\n").unwrap();
        std::fs::write(root.path().join("requirements.txt"), "demo==1\n").unwrap();
        let links = scan(
            [
                "    ^ (from line 3 of requirements.txt)",
                "fatal: bad config line 4 in file .git/config",
                "fatal: bad config line 4 in file src/a.rs(9):",
                "fatal: bad config line 4 in file \"src/a.rs\"",
                "fatal: bad config line 4 in file src/a.rs.",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 4, "{links:?}");
        let find = |path: &str, line: Option<u64>| {
            links
                .iter()
                .find(|link| link.path == path && link.line == line)
                .unwrap_or_else(|| panic!("missing {path}:{line:?} in {links:?}"))
        };
        assert_eq!(
            (
                find("requirements.txt", Some(3)).line,
                find("requirements.txt", Some(3)).column
            ),
            (Some(3), None)
        );
        assert_eq!(find(".git/config", Some(4)).column, None);
        assert_eq!(
            (
                find("src/a.rs", Some(9)).line,
                find("src/a.rs", Some(9)).column
            ),
            (Some(9), None)
        );
        assert_eq!(find("src/a.rs", Some(4)).column, None);
    }

    #[test]
    fn timestamp_paths_keep_fractional_seconds_and_offsets_whole() {
        let line = concat!(
            "/tmp/2026-12-28T10:30:00.123-05:00 ",
            "/tmp/2026-12-28T10:30:00.123+05:30 ",
            "/tmp/2026-12-28T10:30:00.123456-05:30:12 ",
            "file:///tmp/2026-12-28T10:30:00.123-05:00",
        );
        let candidates = timestamp_path_candidates(line);
        assert_eq!(candidates.len(), 3, "{candidates:?}");
        assert_eq!(candidates[0].path, "/tmp/2026-12-28T10:30:00.123-05:00");
        assert_eq!((candidates[0].line, candidates[0].column), (None, None));
        assert_eq!(candidates[1].path, "/tmp/2026-12-28T10:30:00.123+05:30");
        assert_eq!((candidates[1].line, candidates[1].column), (None, None));
        assert_eq!(candidates[2].path, "/tmp/2026-12-28T10:30:00.123456-05:30");
        assert_eq!((candidates[2].line, candidates[2].column), (Some(12), None));

        #[cfg(unix)]
        {
            let root = tempfile::tempdir().unwrap();
            let first = root.path().join("2026-12-28T10:30:00.123-05:00");
            let second = root.path().join("2026-12-28T10:30:00.123456-05:30");
            std::fs::write(&first, "x\n").unwrap();
            std::fs::write(&second, "x\n").unwrap();
            let line = format!("{} {}:12", first.display(), second.display());
            let links = scan([line.as_str()], root.path());
            assert_eq!(links.len(), 2, "{links:?}");
            assert!(links
                .iter()
                .any(|link| link.path == first.display().to_string()
                    && link.line.is_none()
                    && link.column.is_none()));
            assert!(links
                .iter()
                .any(|link| link.path == second.display().to_string()
                    && link.line == Some(12)
                    && link.column.is_none()));
        }
    }

    #[test]
    fn node_stack_frames_keep_punctuation_in_folder_names() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("R&D")).unwrap();
        let first = root.path().join("R&D/start.cjs");
        let second = root.path().join("R&D/a?b.cjs");
        std::fs::write(&first, "x\n").unwrap();
        std::fs::write(&second, "x\n").unwrap();
        let line_one = format!("    at run ({}:2:9)      ", first.display());
        let line_two = format!("    at run ({}:3:4)", second.display());
        let links = scan([line_one.as_str(), line_two.as_str()], root.path());
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links
            .iter()
            .any(|link| link.path == first.display().to_string()
                && link.line == Some(2)
                && link.column == Some(9)));
        assert!(links
            .iter()
            .any(|link| link.path == second.display().to_string()
                && link.line == Some(3)
                && link.column == Some(4)));
        assert!(is_absolute_node_path(r"C:\repo\a.cjs"));
        assert!(!is_absolute_node_path("src/a.rs"));
        let prose = format!("I looked at run ({}:2:9)", first.display());
        assert!(scan([prose.as_str()], root.path()).is_empty());
    }

    #[test]
    fn a_spaced_first_folder_keeps_its_line() {
        let root = project();
        std::fs::create_dir_all(root.path().join("My Docs")).unwrap();
        std::fs::write(root.path().join("My Docs/a.txt"), "hello\n").unwrap();
        let links = scan(
            ["My Docs/a.txt:1:hello", "rg: My Docs/a.txt:12:needle"],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links
            .iter()
            .any(|link| link.path == "My Docs/a.txt" && link.line == Some(12)));
        assert!(links.iter().any(|link| link.path == "My Docs/a.txt"
            && link.line == Some(1)
            && link.column.is_none()));
    }

    #[test]
    fn bare_extensionless_filenames_link_known_existing_names() {
        let root = project();
        for name in [
            "Podfile",
            "Brewfile",
            "Vagrantfile",
            "Dangerfile",
            "CODEOWNERS",
            "Dockerfile",
        ] {
            std::fs::write(root.path().join(name), "x\n").unwrap();
        }
        std::fs::create_dir_all(root.path().join("ios")).unwrap();
        std::fs::write(root.path().join("ios/Podfile"), "x\n").unwrap();
        let links = scan(
            [
                "Podfile",
                "open (Brewfile), then Vagrantfile.",
                "check Dangerfile and CODEOWNERS",
                "ios/Podfile:12:3 and ./Podfile:4",
                "Dockerfile",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 8, "{links:?}");
        let find = |path: &str, line: Option<u64>| {
            links
                .iter()
                .find(|link| link.path == path && link.line == line)
                .unwrap_or_else(|| panic!("missing {path}:{line:?} in {links:?}"))
        };
        for name in [
            "Podfile",
            "Brewfile",
            "Vagrantfile",
            "Dangerfile",
            "CODEOWNERS",
            "Dockerfile",
        ] {
            find(name, None);
        }
        let nested = find("ios/Podfile", Some(12));
        assert_eq!(nested.column, Some(3));
        let relative = find("./Podfile", Some(4));
        assert_eq!(relative.column, None);
    }

    #[test]
    fn bare_extensionless_names_need_a_known_existing_file_and_stay_out_of_urls() {
        let root = project();
        std::fs::write(root.path().join("Podfile"), "x\n").unwrap();
        std::fs::write(root.path().join("Customfile"), "x\n").unwrap();
        std::fs::write(root.path().join("notes.txt"), "x\n").unwrap();
        std::fs::create_dir_all(root.path().join("ios")).unwrap();
        std::fs::write(root.path().join("ios/Podfile"), "x\n").unwrap();
        let links = scan(
            [
                "Customfile",
                "Brewfile",
                "Brewfile:12",
                "https://example.com/Podfile",
                "scp deploy@host:ios/Podfile .",
                "notPodfile and Podfile.tmp and Podfile2",
                "(notes.txt, line 3) in prose",
                "Podfile:abc",
            ],
            root.path(),
        );
        assert!(links.is_empty(), "{links:?}");
        let deep = root.path().join("d".repeat(120));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("Podfile"), "x\n").unwrap();
        let too_long = format!("{}/Podfile", "d".repeat(120));
        assert!(scan([too_long.as_str()], root.path()).is_empty());
    }

    #[test]
    fn bare_extensionless_links_skip_quoted_fragments_urls_and_diagnostic_duplicates() {
        let root = project();
        std::fs::create_dir_all(root.path().join("My Dir")).unwrap();
        std::fs::write(root.path().join("My Dir/Podfile"), "x\n").unwrap();
        std::fs::create_dir_all(root.path().join("Dir")).unwrap();
        std::fs::write(root.path().join("Dir/Podfile"), "x\n").unwrap();
        std::fs::write(root.path().join("Podfile"), "x\n").unwrap();

        let quoted = scan([r#""My Dir/Podfile""#], root.path());
        assert_eq!(quoted.len(), 1, "{quoted:?}");
        assert_eq!(quoted[0].path, "My Dir/Podfile");

        let bare_quoted = scan([r#"see "Podfile" here"#], root.path());
        assert_eq!(bare_quoted.len(), 1, "{bare_quoted:?}");
        assert_eq!(bare_quoted[0].path, "Podfile");

        let url = scan(
            ["see https://example.com/(Podfile) and (Podfile)"],
            root.path(),
        );
        assert_eq!(url.len(), 1, "{url:?}");
        assert_eq!(url[0].path, "Podfile");

        let diagnostics = scan(
            [
                r#"File "Podfile", line 12"#,
                "fatal: bad config line 4 in file Podfile",
                "(from line 3 of Podfile)",
            ],
            root.path(),
        );
        assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
        assert!(
            diagnostics.iter().all(|link| link.line.is_some()),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn a_shell_quoted_name_from_ls_is_a_link() {
        let root = project();
        std::fs::write(root.path().join("it's.md"), "#\n").unwrap();
        std::fs::write(root.path().join("a!b.md"), "#\n").unwrap();
        std::fs::write(root.path().join("a&b.md"), "#\n").unwrap();
        let links = scan(
            [
                "-rw-rw-r-- 1 user user 0 Dec 25 04:23 \"it's.md\"",
                "-rw-rw-r-- 1 user user 0 Dec 25 04:23 'a!b.md'",
                "-rw-rw-r-- 1 user user 0 Dec 25 04:23 'a&b.md'",
            ],
            root.path(),
        );
        let paths: Vec<&str> = links.iter().map(|link| link.path.as_str()).collect();
        assert_eq!(paths.len(), 3, "{links:?}");
        for name in ["it's.md", "a!b.md", "a&b.md"] {
            assert!(paths.contains(&name), "{links:?}");
        }
    }

    #[test]
    fn a_quoted_glob_markup_or_remote_target_is_not_a_link() {
        let root = project();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/readme.md"), "#\n").unwrap();
        let links = scan(
            [
                "eslint \"src/**/*.ts\" \"</div>\"",
                "scp \"deploy@host:docs/readme.md:12\" .",
                "scp deploy@host:docs/readme.md:12 .",
                "rsync -av deploy@host:\"docs/readme.md:12\" ./readme.md",
            ],
            root.path(),
        );
        assert!(links.is_empty(), "{links:?}");
    }

    #[test]
    fn a_local_reference_beside_a_remote_target_is_still_a_link() {
        let root = project();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/readme.md"), "#\n").unwrap();
        let links = scan(
            ["scp deploy@host:docs/readme.md:12 src/a.rs:4"],
            root.path(),
        );
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "src/a.rs");
        assert_eq!(links[0].line, Some(4));
    }

    #[test]
    fn a_local_package_scheme_is_not_a_remote_target() {
        let root = project();
        let links = scan(["pnpm add pkg@workspace:src/a.rs:12"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "src/a.rs");
    }

    #[test]
    fn git_binary_files_lines_link_the_unprefixed_paths() {
        let root = project();
        std::fs::create_dir_all(root.path().join("assets")).unwrap();
        std::fs::write(root.path().join("assets/logo.png"), b"x").unwrap();
        std::fs::write(root.path().join("assets/old logo.png"), b"x").unwrap();
        let links = scan(
            [
                "Binary files a/assets/logo.png and b/assets/logo.png differ",
                "Binary files a/assets/old logo.png and b/assets/logo.png differ",
                "Binary files /dev/null and b/assets/logo.png differ",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links
            .iter()
            .any(|link| link.path == "assets/logo.png" && link.line.is_none()));
        assert!(links
            .iter()
            .any(|link| link.path == "assets/old logo.png" && link.line.is_none()));
    }

    #[test]
    fn an_email_sentence_and_a_local_at_filename_keep_the_local_link() {
        let root = project();
        let links = scan(
            [
                "\"bob@x.com: see src/a.rs:4\"",
                "system/foo@bar.service:ExecStart=src/a.rs:5",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links
            .iter()
            .any(|link| link.path == "src/a.rs" && link.line == Some(4)));
        assert!(links
            .iter()
            .any(|link| link.path == "src/a.rs" && link.line == Some(5)));
    }

    #[test]
    fn a_spaced_path_after_a_label_or_column_gap_is_grown() {
        let root = project();
        std::fs::create_dir_all(root.path().join("My Docs")).unwrap();
        std::fs::write(root.path().join("My Docs/a.txt"), "hello\n").unwrap();
        let links = scan(
            [
                "modified:   My Docs/a.txt:7",
                "ok  My Docs/a.txt:8",
                "named: My Docs/a.txt:9",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 3, "{links:?}");
        for line in [7, 8, 9] {
            assert!(
                links
                    .iter()
                    .any(|link| link.path == "My Docs/a.txt" && link.line == Some(line)),
                "{links:?}"
            );
        }
    }

    #[test]
    fn spaced_left_growth_stops_at_a_sibling_file_or_flag() {
        let root = project();
        std::fs::create_dir_all(root.path().join("My Docs")).unwrap();
        std::fs::write(root.path().join("My Docs/a.txt"), "hello\n").unwrap();
        std::fs::write(root.path().join("src/b.ts"), "x\n").unwrap();
        let links = scan(
            [
                "src/a.rs src/b.ts:2",
                "I moved src/a.rs and then the parser to src/b.ts:3",
                "--flag src/b.ts:4",
                "see My Docs/a.txt:5",
            ],
            root.path(),
        );
        assert!(links
            .iter()
            .any(|link| link.path == "src/b.ts" && link.line == Some(2)));
        assert!(links
            .iter()
            .any(|link| link.path == "src/b.ts" && link.line == Some(3)));
        assert!(links
            .iter()
            .any(|link| link.path == "src/b.ts" && link.line == Some(4)));
        assert!(
            !links.iter().any(|link| link.path.contains(' ')),
            "prose must not join into a path: {links:?}"
        );
    }

    #[test]
    fn a_gnu_ls_escaped_apostrophe_name_is_a_link() {
        let root = project();
        std::fs::write(root.path().join("it's & co.md"), "#\n").unwrap();
        std::fs::write(root.path().join("a & b.md'"), "#\n").unwrap();
        let links = scan(
            [
                "-rw-rw-r-- 1 user group 0 Dec 25 13:01 'it'\\''s & co.md'",
                "'a & b.md'\\'''",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links.iter().any(|link| link.path == "it's & co.md"));
        assert!(links.iter().any(|link| link.path == "a & b.md'"));
    }

    #[test]
    fn a_quoted_name_continued_by_a_dollar_chunk_is_not_shortened() {
        let root = project();
        std::fs::write(root.path().join("a'b.md"), "#\n").unwrap();
        assert!(scan(["'a'\\''b.md'$'\\t''d'"], root.path()).is_empty());
    }

    #[test]
    fn windows_verbatim_paths_keep_their_line_suffix() {
        assert_eq!(
            verbatim_candidate(r"  --> \\?\C:\repo\src\main.rs:4:5"),
            Some((r"\\?\C:\repo\src\main.rs".to_string(), Some(4), Some(5)))
        );
        assert_eq!(
            verbatim_candidate(r"\\?\UNC\srv\share\repo\a.rs:2"),
            Some((r"\\?\UNC\srv\share\repo\a.rs".to_string(), Some(2), None))
        );
        assert_eq!(
            verbatim_candidate(r"\\?\C:\Program Files\a.rs:12"),
            Some((r"\\?\C:\Program Files\a.rs".to_string(), Some(12), None))
        );
        assert_eq!(verbatim_candidate(r"C:\repo\a.rs:2"), None);
    }

    #[test]
    fn a_missing_file_and_a_url_are_not_links() {
        let root = project();
        let links = scan(
            [
                "src/missing.rs:4",
                "http://example.com/a.rs:4",
                "version 1.2.3:4",
            ],
            root.path(),
        );
        assert!(links.is_empty(), "{links:?}");
    }

    #[test]
    fn the_newest_reference_comes_first_and_repeats_collapse() {
        let root = project();
        let links = scan(
            ["older src/a.rs:1", "newer src/a.rs:2", "again src/a.rs:2"],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert_eq!(links[0].line, Some(2));
        assert_eq!(links[1].line, Some(1));
    }

    #[test]
    fn curly_quoted_paths_and_paths_inside_curly_prose_are_links() {
        let root = project();
        std::fs::create_dir_all(root.path().join("src/my dir")).unwrap();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(root.path().join("src/my dir").join(name), "x\n").unwrap();
        }
        let cases = [
            (
                "open \u{201C}src/my dir/a.txt\u{201D} now",
                "src/my dir/a.txt",
            ),
            (
                "open \u{2018}src/my dir/b.txt\u{2019} now",
                "src/my dir/b.txt",
            ),
            (
                "open \u{201C}Can't open 'src/my dir/c.txt'\u{201D} now",
                "src/my dir/c.txt",
            ),
            (
                "open \u{201C}Can\u{2019}t open \u{2018}src/my dir/d.txt\u{2019}\u{201D} now",
                "src/my dir/d.txt",
            ),
        ];
        for (line, expected) in cases {
            let links = scan([line], root.path());
            assert_eq!(links.len(), 1, "{line}: {links:?}");
            assert_eq!(links[0].path, expected, "{line}");
            assert_eq!(links[0].line, None, "{line}");
        }
    }

    #[test]
    fn a_route_folder_path_keeps_parenthesized_and_colon_lines() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("app/(shop)/[id]")).unwrap();
        std::fs::write(root.path().join("app/(shop)/[id]/page.tsx"), "x\n").unwrap();
        let links = scan(
            [
                "[tsl] ERROR in app/(shop)/[id]/page.tsx(10,5)",
                "check app/(shop)/[id]/page.tsx:12",
                "at app/(shop)/[id]/page.tsx:3:1",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 3, "{links:?}");
        assert!(
            links
                .iter()
                .all(|link| link.path == "app/(shop)/[id]/page.tsx"),
            "{links:?}"
        );
        assert!(
            links
                .iter()
                .any(|link| (link.line, link.column) == (Some(10), Some(5))),
            "{links:?}"
        );
        assert!(
            links
                .iter()
                .any(|link| (link.line, link.column) == (Some(12), None)),
            "{links:?}"
        );
        assert!(
            links
                .iter()
                .any(|link| (link.line, link.column) == (Some(3), Some(1))),
            "{links:?}"
        );
    }

    #[test]
    fn sveltekit_and_tanstack_route_folders_keep_their_line_suffix() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src/routes/[[lang=lang]]/[id=int]")).unwrap();
        std::fs::write(
            root.path()
                .join("src/routes/[[lang=lang]]/[id=int]/+page.svelte"),
            "x\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.path().join("src/routes/{-$locale}")).unwrap();
        std::fs::write(root.path().join("src/routes/{-$locale}/x.tsx"), "x\n").unwrap();
        let links = scan(
            [
                "src/routes/[[lang=lang]]/[id=int]/+page.svelte:3",
                "src/routes/{-$locale}/x.tsx:4",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(
            links.iter().any(
                |link| link.path == "src/routes/[[lang=lang]]/[id=int]/+page.svelte"
                    && link.line == Some(3)
            ),
            "{links:?}"
        );
        assert!(
            links
                .iter()
                .any(|link| link.path == "src/routes/{-$locale}/x.tsx" && link.line == Some(4)),
            "{links:?}"
        );
    }

    #[test]
    fn nextjs_intercepting_route_folders_keep_their_prefix() {
        let root = tempfile::tempdir().unwrap();
        for (dir, file) in [
            ("app/@modal/(.)photo/[id]", "page.tsx"),
            ("app/a/b/(..)(..)photo", "page.tsx"),
            ("(.)[id]", "page.tsx"),
            ("app/(...slug)/[id]", "page.tsx"),
        ] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
            std::fs::write(root.path().join(dir).join(file), "x\n").unwrap();
        }
        let links = scan(
            [
                "app/@modal/(.)photo/[id]/page.tsx:3:5",
                "app/a/b/(..)(..)photo/page.tsx:3:5",
                "(.)[id]/page.tsx:3:5",
                "app/(...slug)/[id]/page.tsx:3:5",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 4, "{links:?}");
        for (line, expected) in [
            (
                "app/@modal/(.)photo/[id]/page.tsx:3:5",
                "app/@modal/(.)photo/[id]/page.tsx",
            ),
            (
                "app/a/b/(..)(..)photo/page.tsx:3:5",
                "app/a/b/(..)(..)photo/page.tsx",
            ),
            ("(.)[id]/page.tsx:3:5", "(.)[id]/page.tsx"),
            (
                "app/(...slug)/[id]/page.tsx:3:5",
                "app/(...slug)/[id]/page.tsx",
            ),
        ] {
            assert!(
                links
                    .iter()
                    .any(|link| link.path == expected
                        && (link.line, link.column) == (Some(3), Some(5))),
                "{line}: {links:?}"
            );
        }
    }

    #[test]
    fn wrapper_punctuation_and_assignments_do_not_join_a_route_path() {
        let root = project();
        let links = scan(
            ["(src/a.rs:3)", "[src/a.rs:4]", "KEY=src/a.rs:5"],
            root.path(),
        );
        assert_eq!(links.len(), 3, "{links:?}");
        assert!(
            links.iter().all(|link| link.path == "src/a.rs"),
            "{links:?}"
        );
    }

    #[test]
    fn r_source_references_link_the_printed_line() {
        let root = project();
        std::fs::write(root.path().join("sales.R"), "x\n").unwrap();
        std::fs::create_dir_all(root.path().join("R")).unwrap();
        std::fs::write(root.path().join("R/sales.R"), "x\n").unwrap();
        let links = scan(
            [
                "2: check_rows(kept) at sales.R#72",
                "Error in f() (from R/sales.R#72) : boom",
                "debug at sales.R#31: expr",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 3, "{links:?}");
        for (path, line) in [("sales.R", 72), ("R/sales.R", 72), ("sales.R", 31)] {
            assert!(
                links.iter().any(|link| link.path == path
                    && link.line == Some(line)
                    && link.column.is_none()),
                "{path}:{line} {links:?}"
            );
        }
    }

    #[test]
    fn an_r_line_glued_to_a_letter_or_hash_is_not_a_line() {
        let root = project();
        std::fs::write(root.path().join("sales.R"), "x\n").unwrap();
        let links = scan(
            [
                "see sales.R#4\u{e9}",
                "see R/sales.R#4\u{e9} and R/sales.R#4abc",
                "see sales.R#4# and sales.R#4_",
            ],
            root.path(),
        );
        assert!(links.is_empty(), "{links:?}");
    }

    #[test]
    fn erlang_stack_trace_frames_link_the_line() {
        let root = project();
        std::fs::write(root.path().join("src/a.erl"), "x\n").unwrap();
        std::fs::write(root.path().join("src/a.hrl"), "x\n").unwrap();
        std::fs::write(root.path().join("notes.txt"), "x\n").unwrap();
        let links = scan(
            [
                "in function a:foo/1 (src/a.erl, line 12)",
                "{a,foo,1,[{file,\"src/a.erl\"},{line,14}]}",
                "{a,foo,1,[{file,\"src/a.hrl\"},{line,7}]}",
                "(notes.txt, line 3) in prose",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 3, "{links:?}");
        for (path, line) in [("src/a.erl", 12), ("src/a.erl", 14), ("src/a.hrl", 7)] {
            assert!(
                links
                    .iter()
                    .any(|link| link.path == path && link.line == Some(line)),
                "{path}:{line} {links:?}"
            );
        }
        assert!(
            links.iter().all(|link| link.path != "notes.txt"),
            "{links:?}"
        );
    }

    fn windows_candidates(line: &str) -> Vec<(String, Option<u64>, Option<u64>)> {
        windows_path_groups(line)
            .into_iter()
            .flatten()
            .map(|link| (link.path, link.line, link.column))
            .collect()
    }

    #[test]
    fn zh_cn_powershell_columns_require_the_location_label() {
        let path = r"D:\demo\check.ps1";
        assert_eq!(
            windows_candidates(&format!("所在位置 {path}:3 字符: 5")),
            vec![(path.to_string(), Some(3), Some(5))]
        );
        assert_eq!(
            windows_candidates(&format!("{path}:3 字符: 5")),
            vec![(path.to_string(), Some(3), None)]
        );
        assert_eq!(
            windows_candidates(&format!("所在位置 {path}:3:7 字符: 5")),
            vec![(path.to_string(), Some(3), Some(7))]
        );
    }

    #[test]
    fn plain_windows_drive_paths_keep_compiler_line_and_column_shapes() {
        let cases: [(&str, &str, Option<u64>, Option<u64>); 11] = [
            (
                r"C:\src\Program.cs(12,25): error CS0103: no such name",
                r"C:\src\Program.cs",
                Some(12),
                Some(25),
            ),
            (
                r"C:\My App\src\a.cs(5,2): warning CS0168",
                r"C:\My App\src\a.cs",
                Some(5),
                Some(2),
            ),
            (
                r"C:\src\Program.vb(12,5) : error BC30451: not declared",
                r"C:\src\Program.vb",
                Some(12),
                Some(5),
            ),
            (
                r"C:\src\Program.cs(12-14): warning CS0168: unused",
                r"C:\src\Program.cs",
                Some(12),
                None,
            ),
            (
                r"C:\src\Program.cs(12-14,5): error CS1002",
                r"C:\src\Program.cs",
                Some(12),
                Some(5),
            ),
            (
                r"C:\src\Program.cs(12,5-9): error CS1002",
                r"C:\src\Program.cs",
                Some(12),
                Some(5),
            ),
            (
                r"C:\src\Program.cs(12,5,12,9): error CS0103",
                r"C:\src\Program.cs",
                Some(12),
                Some(5),
            ),
            (
                r"C:\src\Program.cs:12:5",
                r"C:\src\Program.cs",
                Some(12),
                Some(5),
            ),
            (
                r"C:\src\Program.cs#L12",
                r"C:\src\Program.cs",
                Some(12),
                None,
            ),
            (
                r"C:\repo\app\(auth)\page.tsx:3",
                r"C:\repo\app\(auth)\page.tsx",
                Some(3),
                None,
            ),
            (r"C:\src\C#\a.cs:3", r"C:\src\C#\a.cs", Some(3), None),
        ];
        for (line, path, line_number, column) in cases {
            let candidates = windows_candidates(line);
            assert!(
                candidates
                    .iter()
                    .any(|(candidate, candidate_line, candidate_column)| {
                        candidate == path
                            && *candidate_line == line_number
                            && *candidate_column == column
                    }),
                "{line}: {candidates:?}"
            );
        }
    }

    #[test]
    fn windows_unc_relative_and_language_roots_are_paths() {
        let cases: [(&str, &str, Option<u64>, Option<u64>); 11] = [
            (
                r"\\server\share\repo\a.cs:3",
                r"\\server\share\repo\a.cs",
                Some(3),
                None,
            ),
            (
                r"\\wsl$\Ubuntu\home\a.cs:3",
                r"\\wsl$\Ubuntu\home\a.cs",
                Some(3),
                None,
            ),
            (
                r"//server/share/repo/a.cs:3",
                r"//server/share/repo/a.cs",
                Some(3),
                None,
            ),
            (
                r"\\?\C:\repo\src\main.rs:4:5",
                r"\\?\C:\repo\src\main.rs",
                Some(4),
                Some(5),
            ),
            (
                r"\\?\UNC\srv\share\repo\a.rs:2",
                r"\\?\UNC\srv\share\repo\a.rs",
                Some(2),
                None,
            ),
            (r".\src\a.cs:12", r".\src\a.cs", Some(12), None),
            (r"..\src\a.cs:12", r"..\src\a.cs", Some(12), None),
            (r"~\src\a.cs:12", r"~\src\a.cs", Some(12), None),
            (r"C#\Main.cs", r"C#\Main.cs", None, None),
            (r"C#/Program.cs:12", r"C#/Program.cs", Some(12), None),
            (r"F#/App.fs:4", r"F#/App.fs", Some(4), None),
        ];
        for (line, path, line_number, column) in cases {
            let candidates = windows_candidates(line);
            assert!(
                candidates
                    .iter()
                    .any(|(candidate, candidate_line, candidate_column)| {
                        candidate == path
                            && *candidate_line == line_number
                            && *candidate_column == column
                    }),
                "{line}: {candidates:?}"
            );
        }
    }

    #[test]
    fn a_drive_glued_to_a_word_is_not_a_windows_path() {
        assert!(windows_path_groups(r"psql:/a.sql:12").is_empty());
    }

    #[test]
    fn windows_paths_inside_a_uri_scheme_are_not_candidates() {
        for line in [
            r"see https://example.com/C:\repo\a.cs",
            r"fetch file:///C:/repo/a.cs",
            r"[repo](https://example.com/?dir=C:/repo/a.cs)",
        ] {
            assert!(windows_path_groups(line).is_empty(), "{line}");
        }
        assert!(!windows_path_groups(r"see https://example.com/a and C:\repo\a.cs").is_empty());
    }

    #[test]
    fn a_parenthesized_range_opens_at_its_first_line() {
        let root = project();
        let links = scan(
            [
                "src/a.rs(12-14): warning",
                "src/a.rs(13-14,5): error",
                "src/a.rs(15,5-9): error",
                "src/a.rs(16,5,16,9): error",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 4, "{links:?}");
        for (line, column) in [(12, None), (13, Some(5)), (15, Some(5)), (16, Some(5))] {
            assert!(
                links.iter().any(|link| link.path == "src/a.rs"
                    && link.line == Some(line)
                    && link.column == column),
                "{line}:{column:?} {links:?}"
            );
        }
    }

    #[test]
    fn markdown_destinations_resolve_escaped_and_literal_readings() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("src.config"), "x\n").unwrap();
        std::fs::write(root.path().join("src#x.md"), "x\n").unwrap();
        let links = scan(
            [r"[a](src\.config\#file.md)", r"[b](src\#x.md:12)"],
            root.path(),
        );
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links
            .iter()
            .any(|link| link.path == "src.config" && link.line.is_none()));
        assert!(links
            .iter()
            .any(|link| link.path == "src#x.md" && link.line == Some(12)));
    }

    #[test]
    fn markdown_readings_cover_escaped_windows_and_route_destinations() {
        let scan = detect_markdown_candidates(r"[a](src\.config\#file.md)");
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(
            scan.candidates[0].readings,
            vec![
                ("src.config".to_string(), None, None),
                (r"src\.config\#file.md".to_string(), None, None),
            ]
        );
        let scan = detect_markdown_candidates(r"[a](src\#x.md:12)");
        assert_eq!(
            scan.candidates[0].readings,
            vec![
                ("src#x.md".to_string(), Some(12), None),
                (r"src\#x.md".to_string(), Some(12), None),
            ]
        );
        let scan = detect_markdown_candidates(r"[page](C:\repo\app\(auth)\page.tsx)");
        assert_eq!(
            scan.candidates[0].readings,
            vec![(r"C:\repo\app\(auth)\page.tsx".to_string(), None, None)]
        );
    }

    #[test]
    fn markdown_labels_do_not_become_separate_links() {
        let root = project();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/notes.md"), "#\n").unwrap();
        let links = scan(["[src/a.rs:12](docs/notes.md)"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "docs/notes.md");
    }

    #[test]
    fn a_markdown_angle_destination_keeps_spaces() {
        let root = project();
        std::fs::create_dir_all(root.path().join("My Docs")).unwrap();
        std::fs::write(root.path().join("My Docs/a.txt"), "x\n").unwrap();
        let links = scan(["[doc](<My Docs/a.txt:2>)"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "My Docs/a.txt");
        assert_eq!(links[0].line, Some(2));
    }

    #[test]
    fn markdown_url_destinations_are_not_file_links() {
        let root = project();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/notes.md"), "#\n").unwrap();
        let links = scan(
            [
                "[web](https://example.com/src/a.rs)",
                "[mail](mailto:bob@example.com)",
                "[doc](docs/notes.md)",
                "![image](docs/notes.md)",
            ],
            root.path(),
        );
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "docs/notes.md");
    }

    #[cfg(unix)]
    #[test]
    fn a_markdown_literal_backslash_reading_resolves_when_it_exists() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(r"src\#literal.md"), "x\n").unwrap();
        let links = scan([r"[a](src\#literal.md:9)"], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, r"src\#literal.md");
        assert_eq!(links[0].line, Some(9));
    }

    #[test]
    fn git_stat_numstat_mode_and_brace_rename_lines_name_repo_paths() {
        let single = |line: &str| git_single_path_candidates(line);
        assert_eq!(
            single(" package.json               | 3 ++-"),
            vec!["package.json"]
        );
        assert_eq!(
            single(" docs/release plan.md | 12 ++++"),
            vec!["docs/release plan.md"]
        );
        assert_eq!(
            single("12      3       packages/web/app.ts"),
            vec!["packages/web/app.ts"]
        );
        assert_eq!(
            single(" create mode 100644 packages/web/cart.ts"),
            vec!["packages/web/cart.ts"]
        );
        assert_eq!(
            single(" mode change 100644 => 100755 bin/run"),
            vec!["bin/run"]
        );
        assert!(single(" .../components/button.ts | 2 +-").is_empty());
        assert_eq!(
            single("12\t3\tpackages/web/app.ts"),
            vec!["packages/web/app.ts"]
        );
        assert!(single("3915528286 1234 package.json").is_empty());
        assert!(single("12345 3 package.json").is_empty());
        assert!(single("123 4567 package.json").is_empty());
        assert_eq!(
            single("0       0       src/sub/old.ts => dst/new.ts"),
            vec!["src/sub/old.ts => dst/new.ts", "dst/new.ts"]
        );
        assert_eq!(
            single(" report => final.txt         | 1 +"),
            vec!["report => final.txt", "final.txt"]
        );
        assert_eq!(
            single(" rename docs/notes.md => guide book.md (100%)"),
            vec!["guide book.md"]
        );
        assert_eq!(
            single(" ~/old => dst/new.ts  | 0"),
            vec!["./~/old => dst/new.ts", "dst/new.ts"]
        );
        assert_eq!(
            single(" rename old.md => ~/new.md (100%)"),
            vec!["./~/new.md"]
        );
        assert!(single(" a => b => c.ts | 0").is_empty());
        assert!(single(" create mode 100644 a => b.ts").is_empty());
        assert_eq!(
            single("0\t0\tdocs/start.md => guide.md "),
            vec!["docs/start.md => guide.md ", "guide.md "]
        );
    }

    #[cfg(unix)]
    #[test]
    fn git_numstat_links_keep_a_trailing_space_in_the_printed_name() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("guide.md "), "x\n").unwrap();
        let links = scan(["0\t0\tdocs/start.md => guide.md "], root.path());
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].path, "guide.md ");
        assert!(links[0].line.is_none());
    }

    #[test]
    fn git_brace_renames_pair_the_right_braces() {
        let new_path =
            |field: &str| git_brace_rename_candidate(&format!("0       0       {field}"));
        assert_eq!(
            new_path("src/{my file.ts => new file.ts}").as_deref(),
            Some("src/new file.ts")
        );
        assert_eq!(
            new_path("assets/{img => icons}/logo.png").as_deref(),
            Some("assets/icons/logo.png")
        );
        assert_eq!(
            new_path("src/{a => b}/app.ts").as_deref(),
            Some("src/b/app.ts")
        );
        assert_eq!(
            new_path("t/{{{cookiecutter.slug}}/a.py => {{cookiecutter.name}}/b.py}").as_deref(),
            Some("t/{{cookiecutter.name}}/b.py")
        );
        assert_eq!(
            new_path("pkg/{{a => b}/x.ts => y/z.ts}").as_deref(),
            Some("pkg/y/z.ts")
        );
        assert_eq!(
            new_path("src/{x.ts => y}.ts}").as_deref(),
            Some("src/y}.ts")
        );
        assert_eq!(new_path("src/{v1}/a.ts => other/b}/c.ts"), None);
        assert_eq!(new_path("src/{c.ts => a => b.ts}"), None);
        assert_eq!(
            git_brace_rename_candidate(" src/{my file.ts => new file.ts}  | 0").as_deref(),
            Some("src/new file.ts")
        );
    }

    #[test]
    fn git_lines_resolve_from_the_repository_root_above_a_subfolder_cwd() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        std::fs::create_dir_all(repo.path().join("sub")).unwrap();
        std::fs::create_dir_all(repo.path().join("packages/web")).unwrap();
        std::fs::write(repo.path().join("package.json"), "{}\n").unwrap();
        std::fs::write(repo.path().join("packages/web/app.ts"), "x\n").unwrap();
        std::fs::create_dir_all(repo.path().join("src/b")).unwrap();
        std::fs::write(repo.path().join("src/b/app.ts"), "x\n").unwrap();
        std::fs::write(repo.path().join("guide book.md"), "#\n").unwrap();
        let cwd = repo.path().join("sub");
        let links = scan(
            [
                "12      3       packages/web/app.ts",
                " package.json               | 3 ++-",
                "0       0       src/{a => b}/app.ts",
                " rename docs/notes.md => guide book.md (100%)",
                "Binary files a/assets/logo.png and b/assets/logo.png differ",
            ],
            &cwd,
        );
        assert_eq!(links.len(), 4, "{links:?}");
        let paths: Vec<&str> = links.iter().map(|link| link.path.as_str()).collect();
        for expected in [
            "packages/web/app.ts",
            "package.json",
            "src/b/app.ts",
            "guide book.md",
        ] {
            assert!(paths.contains(&expected), "{expected}: {links:?}");
        }
        let app = links
            .iter()
            .find(|link| link.path == "packages/web/app.ts")
            .unwrap();
        assert_eq!(
            app.absolute,
            std::fs::canonicalize(repo.path().join("packages/web/app.ts")).unwrap()
        );
        let decoy = scan(["3915528286 1234 package.json"], &cwd);
        assert!(decoy.is_empty(), "{decoy:?}");
    }

    #[test]
    fn a_git_file_marks_a_repository_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".git"), "gitdir: ../elsewhere\n").unwrap();
        let nested = root.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(find_repo_root(&nested), root.path());
    }
}
