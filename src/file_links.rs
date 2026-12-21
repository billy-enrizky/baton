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

fn line_links(line: &str, cwd: &Path) -> Vec<FileLink> {
    let mut links = Vec::new();
    // A compiler can print a path with spaces without quoting it. Try the
    // words before a `line:column` from the left, so the longest suffix that
    // names a real file wins and a leading tool name is dropped.
    for caps in line_column_regex().captures_iter(line) {
        let Some(prefix) = line.get(..caps.get(0).map(|m| m.start()).unwrap_or(0)) else {
            continue;
        };
        let words: Vec<&str> = prefix.split_whitespace().collect();
        if words.len() > 12 {
            continue;
        }
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        for start in 0..words.len() {
            let candidate = words[start..].join(" ");
            let candidate = candidate.trim_end_matches(':');
            if let Some(link) = resolved(candidate, line_number, column, cwd, line) {
                links.push(link);
                break;
            }
        }
    }
    for caps in suffix_regex().captures_iter(line) {
        let path = caps.name("path").map(|m| m.as_str()).unwrap_or("");
        let line_number = caps
            .name("line")
            .or_else(|| caps.name("hash_line"))
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = resolved(path, line_number, column, cwd, line) {
            links.push(link);
        }
    }
    for caps in paren_regex().captures_iter(line) {
        let path = caps.name("path").map(|m| m.as_str()).unwrap_or("");
        let line_number = caps
            .name("line")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let column = caps
            .name("column")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let Some(link) = resolved(path, line_number, column, cwd, line) {
            links.push(link);
        }
    }
    if let Some((path, line_number, column)) = verbatim_candidate(line) {
        if let Some(link) = resolved(&path, line_number, column, cwd, line) {
            links.push(link);
        }
    }
    for caps in quoted_regex().captures_iter(line) {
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
}
