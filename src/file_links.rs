//! File references a transcript already contains.
//!
//! A terminal cannot click a link, so Baton turns the common `path:line`
//! shapes a harness prints into a picker a person can open at the exact line.

use std::collections::HashSet;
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
            r"(?P<path>[A-Za-z0-9_.~@+/-]+\.[A-Za-z0-9_+-]+)\((?P<line>[0-9]+)(?:,[ ]*(?P<column>[0-9]+))?\)",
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
/// regular file under `cwd`, so a version number or a URL cannot become one.
pub fn scan<'a>(texts: impl IntoIterator<Item = &'a str>, cwd: &Path) -> Vec<FileLink> {
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    let texts: Vec<&str> = texts.into_iter().collect();
    for text in texts.into_iter().rev() {
        for line in text.lines().rev() {
            for link in line_links(line, cwd) {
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
        Regex::new(r"\.[\p{L}\p{N}][\p{L}\p{N}\p{M}_+-]*(?::[0-9]+)?(?::[0-9]+)?[.,;:!?]*$")
            .expect("filename word regex")
    })
}

/// rg, grep, and git grep print a relative path with an unquoted spaced first
/// folder (`My Docs/a.txt:1:hello`), so the path regex starts at its second
/// word. Walk the words to the left back to where the tool printed the path.
/// A sibling file (a word with a path separator or a file name) or a flag
/// ends the walk. Every guess costs a file check, so no other start is offered.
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
            || word.contains('/')
            || word.contains('\\')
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

fn line_links(line: &str, cwd: &Path) -> Vec<FileLink> {
    let mut links = Vec::new();
    let remote = remote_target_ranges(line);
    let blocked = |start: usize| {
        remote
            .iter()
            .any(|(from, to)| start >= *from && start < *to)
    };
    // A compiler can print a path with spaces without quoting it. Try the
    // words before a `line:column` from the left, so the longest suffix that
    // names a real file wins and a leading tool name is dropped.
    for caps in line_column_regex().captures_iter(line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        let prefix = &line[..matched.start()];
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
            if let Some(link) = resolved(candidate, line_number, column, cwd, line) {
                links.push(link);
                break;
            }
        }
    }
    // `path.ext:line[:column]` and `path.ext#Lline`. rg and grep print a
    // relative path with an unquoted spaced first folder (`My Docs/a.txt:1:hello`),
    // so grow left across the words that lead to the printed path.
    for caps in suffix_regex().captures_iter(line) {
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
        let prefix = &line[..path_match.start()];
        let mut candidates: Vec<(usize, String)> = Vec::new();
        if prefix.is_empty() || prefix.ends_with(char::is_whitespace) {
            if let Some(start) = grow_left_spaced_path(line, path_match.start()) {
                candidates.push((start, format!("{}{path}", &line[start..path_match.start()])));
            }
        }
        if let Some(start) = grow_left_route_folder(line, path_match.start()) {
            candidates.push((start, format!("{}{path}", &line[start..path_match.start()])));
        }
        candidates.push((path_match.start(), path.to_string()));
        for (offset, candidate) in candidates {
            if blocked(offset) {
                continue;
            }
            if let Some(link) = resolved(&candidate, line_number, column, cwd, line) {
                links.push(link);
                break;
            }
        }
    }
    // R prints `path.R#line` in traceback frames, sourced errors, and the
    // browser. A letter, digit, `_`, or `#` after the number means it was not
    // a line reference (for example `sales.R#4abc` or `sales.R#4#L2`).
    for caps in r_source_reference_regex().captures_iter(line) {
        let Some(matched) = caps.get(0) else {
            continue;
        };
        if line[matched.end()..]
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
        let prefix = &line[..path_match.start()];
        let mut candidates: Vec<(usize, String)> = Vec::new();
        if prefix.is_empty() || prefix.ends_with(char::is_whitespace) {
            if let Some(start) = grow_left_spaced_path(line, path_match.start()) {
                candidates.push((
                    start,
                    format!(
                        "{}{}",
                        &line[start..path_match.start()],
                        path_match.as_str()
                    ),
                ));
            }
        }
        if let Some(start) = grow_left_route_folder(line, path_match.start()) {
            candidates.push((
                start,
                format!(
                    "{}{}",
                    &line[start..path_match.start()],
                    path_match.as_str()
                ),
            ));
        }
        candidates.push((path_match.start(), path_match.as_str().to_string()));
        for (offset, candidate) in candidates {
            if blocked(offset) {
                continue;
            }
            if let Some(link) = resolved(&candidate, line_number, None, cwd, line) {
                links.push(link);
                break;
            }
        }
    }
    for caps in erlang_stack_frame_regex().captures_iter(line) {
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
        if let Some(link) = resolved(path, line_number, None, cwd, line) {
            links.push(link);
        }
    }
    for caps in erlang_file_tuple_regex().captures_iter(line) {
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
        if let Some(link) = resolved(path, line_number, None, cwd, line) {
            links.push(link);
        }
    }
    for caps in paren_regex().captures_iter(line) {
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
        if let Some(start) = grow_left_route_folder(line, path_start) {
            candidates.push((start, format!("{}{path}", &line[start..path_start])));
        }
        candidates.push((path_start, path.to_string()));
        for (offset, candidate) in candidates {
            if blocked(offset) {
                continue;
            }
            if let Some(link) = resolved(&candidate, line_number, column, cwd, line) {
                links.push(link);
                break;
            }
        }
    }
    if let Some((path, line_number, column)) = verbatim_candidate(line) {
        if let Some(link) = resolved(&path, line_number, column, cwd, line) {
            links.push(link);
        }
    }
    for caps in quoted_regex().captures_iter(line) {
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
        if let Some(link) = resolved(path, line_number, column, cwd, line) {
            links.push(link);
        }
    }
    for span in shell_quoted_spans(line)
        .into_iter()
        .chain(curly_quoted_spans(line))
    {
        if remote
            .iter()
            .any(|(from, to)| span.inner_start < *to && span.inner_end > *from)
        {
            continue;
        }
        if quoted_line_tail_regex().is_match(&line[span.inner_end..])
            || erlang_line_tail_regex().is_match(&line[span.inner_end..])
        {
            continue;
        }
        if !quoted_name_is_path_candidate(&span.text) {
            continue;
        }
        if let Some(link) = resolved(&span.text, None, None, cwd, line) {
            links.push(link);
        }
    }
    for path in git_binary_files(line) {
        if let Some(link) = resolved(path, None, None, cwd, line) {
            links.push(link);
        }
    }
    links
}

fn resolved(
    raw: &str,
    line: Option<u64>,
    column: Option<u64>,
    cwd: &Path,
    source: &str,
) -> Option<FileLink> {
    let path = raw.trim();
    if path.is_empty() || path.contains("://") || path.starts_with("http") {
        return None;
    }
    let target = PathBuf::from(path);
    let target = if target.is_absolute() {
        target
    } else {
        cwd.join(target.strip_prefix("./").unwrap_or(&target))
    };
    if !target.is_file() {
        return None;
    }
    let context: String = source.trim().chars().take(MAX_CONTEXT_CHARS).collect();
    Some(FileLink {
        path: path.to_string(),
        line,
        column,
        context,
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
}
