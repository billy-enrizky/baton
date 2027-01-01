//! The small YAML scalar rules Baton needs for frontmatter.
//!
//! Baton reads one `key: value` line at a time, never a full YAML document.
//! The rules that matter are quoted values, an unquoted `#` comment after
//! whitespace, and block indicators that have no single-line value.

/// Reads one frontmatter scalar. A quoted value keeps `#`; an unquoted `#`
/// after whitespace starts a comment. An empty value or a block indicator
/// (`>`, `|`, and their chomping forms) has no scalar.
pub fn scalar_value(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('"') {
        return double_quoted(rest);
    }
    if let Some(rest) = value.strip_prefix('\'') {
        return single_quoted(rest);
    }
    let end = value
        .char_indices()
        .find(|(index, ch)| {
            *ch == '#'
                && (*index == 0
                    || value[..*index]
                        .chars()
                        .last()
                        .is_some_and(char::is_whitespace))
        })
        .map(|(index, _)| index)
        .unwrap_or(value.len());
    let value = value[..end].trim();
    if value.is_empty() || value.starts_with('>') || value.starts_with('|') {
        None
    } else {
        Some(value.to_string())
    }
}

/// Reads a YAML 1.1 boolean scalar the way Claude Code reads skill
/// frontmatter: quoted or plain true/false, the word forms YAML 1.1 accepts,
/// the `1`/`0` numbers, and the explicit `!!bool` tag.
pub fn boolean_value(value: &str) -> Option<bool> {
    let value = untag_boolean(value.trim());
    let decoded = if let Some(rest) = value.strip_prefix('"') {
        double_quoted(rest)
    } else if let Some(rest) = value.strip_prefix('\'') {
        single_quoted(rest)
    } else {
        Some(value.to_string())
    };
    match decoded?.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "y" | "1" => Some(true),
        "false" | "no" | "off" | "n" | "0" => Some(false),
        _ => None,
    }
}

fn untag_boolean(value: &str) -> &str {
    for tag in ["!!bool", "!<tag:yaml.org,2002:bool>"] {
        if let Some(rest) = value.strip_prefix(tag) {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return rest.trim();
            }
        }
    }
    value
}

/// Reads a boolean key from the frontmatter block lines.
pub fn boolean_from_lines(lines: &[&str], key: &str) -> Option<bool> {
    boolean_value(&value_from_lines(lines, key)?)
}

/// Reads a key's scalar from a frontmatter block. The value may be inline,
/// continue on indented lines, or use a folded (`>`) or literal (`|`) block.
/// The key starts at column zero and may be plain or quoted.
pub fn value_from_lines(lines: &[&str], key: &str) -> Option<String> {
    for (index, line) in lines.iter().enumerate() {
        let Some(rest) = key_rest(line, key) else {
            continue;
        };
        return parse_value(rest, &lines[index + 1..]);
    }
    None
}

/// The remainder after `key:` at the start of a frontmatter line. The key may
/// be plain or wrapped in one matching pair of single or double quotes.
fn key_rest<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    for quote in [None, Some('"'), Some('\'')] {
        let rest = match quote {
            None => line.strip_prefix(key),
            Some(quote) => line
                .strip_prefix(quote)
                .and_then(|rest| rest.strip_prefix(key))
                .and_then(|rest| rest.strip_prefix(quote)),
        };
        let Some(rest) = rest.and_then(|rest| rest.strip_prefix(':')) else {
            continue;
        };
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some(rest);
        }
    }
    None
}

fn parse_value(first: &str, following: &[&str]) -> Option<String> {
    let first = first.trim();
    if first.starts_with('>') || first.starts_with('|') {
        return block_value(following, first.starts_with('>'));
    }
    if first.is_empty() {
        return next_line_value(following);
    }
    if first.starts_with('"') || first.starts_with('\'') {
        return quoted_value(first, following);
    }
    Some(append_continuations(scalar_value(first)?, following))
}

/// YAML folds one line break into a space and each blank line into a newline.
fn fold_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\n' {
            out.push(ch);
            continue;
        }
        let mut extra = 0;
        while chars.peek() == Some(&'\n') {
            chars.next();
            extra += 1;
        }
        if extra == 0 {
            out.push(' ');
        } else {
            for _ in 0..extra {
                out.push('\n');
            }
        }
    }
    out
}

/// The index of the quote that closes a scalar still open on this line.
fn closing_index(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if quote == '"' {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                return Some(index);
            }
        } else if ch == '\'' {
            if chars.peek().is_some_and(|(_, next)| *next == '\'') {
                chars.next();
                continue;
            }
            return Some(index);
        }
    }
    None
}

fn decode_quoted(inner: &str, quote: char) -> Option<String> {
    let mut text = fold_lines(inner);
    text.push(quote);
    if quote == '"' {
        double_quoted(&text)
    } else {
        single_quoted(&text)
    }
}

/// A quoted value that may run past its line. While the quote is open, a
/// `#`-leading or blank line is content, not a comment or the end of the value.
fn quoted_value(first: &str, following: &[&str]) -> Option<String> {
    let quote = first.chars().next()?;
    let mut text = first.chars().skip(1).collect::<String>();
    if let Some(index) = closing_index(&text, quote) {
        return Some(append_continuations(
            decode_quoted(&text[..index], quote)?,
            following,
        ));
    }
    for line in following {
        if line.trim().is_empty() {
            text.push('\n');
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            return None;
        }
        text.push('\n');
        text.push_str(line.trim());
        if let Some(index) = closing_index(&text, quote) {
            return decode_quoted(&text[..index], quote);
        }
    }
    None
}

/// A value that starts on the line after the key. A sequence or a mapping is
/// not the scalar this key needs, so it yields no value instead of its text.
fn next_line_value(following: &[&str]) -> Option<String> {
    let start = following.iter().position(|line| !line.trim().is_empty())?;
    let first = following[start];
    if !first.starts_with(' ') && !first.starts_with('\t') {
        return None;
    }
    let value = first.trim();
    if value.starts_with('#') {
        return None;
    }
    if value == "-" || value.starts_with("- ") || value.starts_with("-\t") {
        return None;
    }
    if value.starts_with('>') || value.starts_with('|') {
        return block_value(&following[start + 1..], value.starts_with('>'));
    }
    if is_mapping_line(value) {
        return None;
    }
    if value.starts_with('"') || value.starts_with('\'') {
        return quoted_value(value, &following[start + 1..]);
    }
    Some(append_continuations(
        scalar_value(value)?,
        &following[start + 1..],
    ))
}

fn is_mapping_line(value: &str) -> bool {
    let Some((key, rest)) = value.split_once(':') else {
        return false;
    };
    !key.is_empty()
        && !key.chars().any(char::is_whitespace)
        && (rest.is_empty() || rest.starts_with(' '))
}

/// Whether a frontmatter key holds a non-empty YAML mapping: an inline
/// `{...}` with at least one entry, or an indented block whose first entry is
/// a `key:` line. A sequence (block or flow), a scalar, and an empty value are
/// not mappings. Claude reads a skill's `hooks` as a YAML object and ignores a
/// list.
pub fn mapping_from_lines(lines: &[&str], key: &str) -> bool {
    for (index, line) in lines.iter().enumerate() {
        let Some(rest) = key_rest(line, key) else {
            continue;
        };
        let first = rest.trim();
        if let Some(flow) = first.strip_prefix('{') {
            return flow_has_entry(flow, &lines[index + 1..]);
        }
        if !first.is_empty() && !first.starts_with('#') {
            return false;
        }
        for next in &lines[index + 1..] {
            let value = next.trim();
            if value.is_empty() || value.starts_with('#') {
                continue;
            }
            if !next.starts_with(' ') && !next.starts_with('\t') {
                return false;
            }
            if value == "-" || value.starts_with("- ") || value.starts_with("-\t") {
                return false;
            }
            return is_mapping_line(value);
        }
        return false;
    }
    false
}

/// Whether a YAML flow mapping that opened with `{` holds an entry before its
/// closing `}`. The flow may span lines and carry comments; the first
/// character that is neither whitespace nor a comment decides it.
fn flow_has_entry(rest: &str, following: &[&str]) -> bool {
    for line in std::iter::once(rest).chain(following.iter().copied()) {
        let content = line.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        return !content.starts_with('}');
    }
    false
}

fn append_continuations(mut text: String, following: &[&str]) -> String {
    let mut continued = Vec::new();
    for line in following {
        if line.trim().is_empty() {
            continued.push("");
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            break;
        }
        let value = line.trim();
        if value.starts_with('#') {
            break;
        }
        continued.push(value);
    }
    let joined = continued
        .iter()
        .filter(|line| !line.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if !joined.is_empty() {
        text.push(' ');
        text.push_str(&joined);
    }
    text
}

fn block_value(following: &[&str], folded: bool) -> Option<String> {
    let mut block = Vec::new();
    let mut indent = None;
    for line in following {
        if line.trim().is_empty() {
            block.push(String::new());
            continue;
        }
        let spaces = line.chars().take_while(|ch| *ch == ' ').count();
        if spaces == 0 {
            break;
        }
        let cut = *indent.get_or_insert(spaces);
        block.push(line[cut.min(spaces)..].to_string());
    }
    while block.last().is_some_and(String::is_empty) {
        block.pop();
    }
    if block.is_empty() {
        return None;
    }
    let text = if folded {
        block
            .iter()
            .filter(|line| !line.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        block.join("\n")
    };
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn double_quoted(rest: &str) -> Option<String> {
    let mut escaped = false;
    let mut out = String::new();
    for ch in rest.chars() {
        if escaped {
            if ch == '"' || ch == '\\' {
                out.push(ch);
            } else {
                out.push('\\');
                out.push(ch);
            }
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => return Some(out),
            _ => out.push(ch),
        }
    }
    None
}

fn single_quoted(rest: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        if ch != '\'' {
            out.push(ch);
            continue;
        }
        if chars.next() == Some('\'') {
            out.push('\'');
            continue;
        }
        return Some(out);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        boolean_from_lines, boolean_value, mapping_from_lines, scalar_value, value_from_lines,
    };

    #[test]
    fn an_unquoted_comment_needs_whitespace_before_the_hash() {
        assert_eq!(
            scalar_value("Summarize a change quickly # keep it short").as_deref(),
            Some("Summarize a change quickly")
        );
        assert_eq!(
            scalar_value("https://example.com/#fragment").as_deref(),
            Some("https://example.com/#fragment")
        );
        assert_eq!(scalar_value("C#").as_deref(), Some("C#"));
        assert_eq!(scalar_value("Ship #1").as_deref(), Some("Ship"));
    }

    #[test]
    fn quotes_hide_a_comment_and_unescape() {
        assert_eq!(
            scalar_value("\"Ship #1\" # trailing").as_deref(),
            Some("Ship #1")
        );
        assert_eq!(scalar_value("'It''s here'").as_deref(), Some("It's here"));
        assert_eq!(
            scalar_value("\"A \\\"quoted\\\" word\"").as_deref(),
            Some("A \"quoted\" word")
        );
    }

    #[test]
    fn folded_literal_and_plain_continuations_are_read() {
        let folded = [
            "name: demo",
            "description: >",
            "  First line",
            "  second line",
            "",
            "body: ignored",
        ];
        assert_eq!(
            value_from_lines(&folded, "description").as_deref(),
            Some("First line second line")
        );

        let literal = ["description: |", "  First line", "  second line"];
        assert_eq!(
            value_from_lines(&literal, "description").as_deref(),
            Some("First line\nsecond line")
        );

        let plain = ["description: First line", "  second line", "name: next"];
        assert_eq!(
            value_from_lines(&plain, "description").as_deref(),
            Some("First line second line")
        );
    }

    #[test]
    fn quoted_frontmatter_keys_are_read() {
        let double = ["\"description\": \"Ship #1\"", "\"user-invocable\": false"];
        assert_eq!(
            value_from_lines(&double, "description").as_deref(),
            Some("Ship #1")
        );
        assert_eq!(boolean_from_lines(&double, "user-invocable"), Some(false));

        let single = [
            "'description': 'It''s here'",
            "'disable-model-invocation': true",
        ];
        assert_eq!(
            value_from_lines(&single, "description").as_deref(),
            Some("It's here")
        );
        assert_eq!(
            boolean_from_lines(&single, "disable-model-invocation"),
            Some(true)
        );

        let block = ["\"description\": >", "  First line", "  second line"];
        assert_eq!(
            value_from_lines(&block, "description").as_deref(),
            Some("First line second line")
        );
    }

    #[test]
    fn mismatched_quotes_and_spaced_colons_do_not_match_a_key() {
        assert_eq!(
            value_from_lines(&["\"description': value"], "description"),
            None
        );
        assert_eq!(
            value_from_lines(&["\"description\" : value"], "description"),
            None
        );
        assert_eq!(
            value_from_lines(&["\"description\" value"], "description"),
            None
        );
        assert_eq!(
            value_from_lines(&["\"description-extra\": value"], "description"),
            None
        );
        assert_eq!(
            value_from_lines(&["\"description\":value"], "description"),
            None
        );
        assert_eq!(
            value_from_lines(&["description:value"], "description"),
            None
        );
        let orca = ["\"name': misquoted", "description: Build docs"];
        assert_eq!(
            value_from_lines(&orca, "description").as_deref(),
            Some("Build docs")
        );
    }

    #[test]
    fn an_open_quoted_scalar_keeps_hash_lines_and_blank_breaks() {
        let lines = [
            "description: \"Triages issues like",
            "  #12 and #34.\"",
            "name: next",
        ];
        assert_eq!(
            value_from_lines(&lines, "description").as_deref(),
            Some("Triages issues like #12 and #34.")
        );
        let blank = [
            "description: 'First line",
            "",
            "  second line",
            "  third'",
            "name: next",
        ];
        assert_eq!(
            value_from_lines(&blank, "description").as_deref(),
            Some("First line\nsecond line third")
        );
        let doubled = ["description: 'It''s open", "  and done'"];
        assert_eq!(
            value_from_lines(&doubled, "description").as_deref(),
            Some("It's open and done")
        );
        let next_line = ["description:", "  \"First", "  #second\""];
        assert_eq!(
            value_from_lines(&next_line, "description").as_deref(),
            Some("First #second")
        );
        let unterminated = ["description: \"never closed", "  more"];
        assert_eq!(value_from_lines(&unterminated, "description"), None);
    }

    #[test]
    fn a_next_line_scalar_is_read() {
        let lines = [
            "name: cli-flags",
            "description:",
            "  --strict mode validates",
            "  schemas.",
            "body: ignored",
        ];
        assert_eq!(
            value_from_lines(&lines, "description").as_deref(),
            Some("--strict mode validates schemas.")
        );
        let quoted = ["description:", "  \"Ship #1\""];
        assert_eq!(
            value_from_lines(&quoted, "description").as_deref(),
            Some("Ship #1")
        );
        let stopped = ["description:", "  only this", "name: next"];
        assert_eq!(
            value_from_lines(&stopped, "description").as_deref(),
            Some("only this")
        );
    }

    #[test]
    fn a_next_line_sequence_mapping_or_comment_is_not_a_scalar() {
        let cases = [
            vec!["description:", "  - item"],
            vec!["description:", "  -"],
            vec!["description:", "  key: value"],
            vec!["description:", "  \"detail\": text"],
            vec!["description:", "  'detail': text"],
            vec!["description:", "  # only a comment"],
        ];
        for lines in cases {
            assert_eq!(value_from_lines(&lines, "description"), None, "{lines:?}");
        }
    }

    #[test]
    fn a_next_line_block_indicator_is_read() {
        let folded = ["description:", "  >", "  First line", "  second line"];
        assert_eq!(
            value_from_lines(&folded, "description").as_deref(),
            Some("First line second line")
        );
    }

    #[test]
    fn a_block_stops_at_the_next_key_and_keeps_a_comment() {
        let folded = [
            "description: >",
            "  Keep # this",
            "  and this",
            "name: next",
            "  ignored: true",
        ];
        assert_eq!(
            value_from_lines(&folded, "description").as_deref(),
            Some("Keep # this and this")
        );
        assert_eq!(
            value_from_lines(&["description: inline # comment"], "description").as_deref(),
            Some("inline")
        );
    }

    #[test]
    fn empty_and_block_values_have_no_scalar() {
        for value in ["", "   ", ">", "|", ">-", "|+", ">2"] {
            assert_eq!(scalar_value(value), None, "{value:?}");
        }
        assert_eq!(scalar_value("\"\"").as_deref(), Some(""));
    }

    #[test]
    fn yaml_boolean_spellings_resolve() {
        for (value, expected) in [
            ("true", Some(true)),
            ("TRUE", Some(true)),
            ("yes", Some(true)),
            ("on", Some(true)),
            ("y", Some(true)),
            ("1", Some(true)),
            ("false", Some(false)),
            ("False", Some(false)),
            ("no", Some(false)),
            ("off", Some(false)),
            ("n", Some(false)),
            ("0", Some(false)),
            ("!!bool false", Some(false)),
            ("!!bool true", Some(true)),
            ("!!bool \"false\"", Some(false)),
            ("!!bool 'true'", Some(true)),
            ("!<tag:yaml.org,2002:bool> false", Some(false)),
            ("!<tag:yaml.org,2002:bool> \"no\"", Some(false)),
            ("\"true\"", Some(true)),
            ("maybe", None),
            ("", None),
            ("!!boolean false", None),
        ] {
            assert_eq!(boolean_value(value), expected, "{value:?}");
        }
    }

    #[test]
    fn boolean_frontmatter_keys_strip_comments_and_quotes() {
        let lines = [
            "user-invocable: false # hide",
            "disable-model-invocation: yes",
            "quoted: \"off\"",
            "tagged: !!bool false",
            "missing:",
            "plain: true",
        ];
        assert_eq!(boolean_from_lines(&lines, "user-invocable"), Some(false));
        assert_eq!(
            boolean_from_lines(&lines, "disable-model-invocation"),
            Some(true)
        );
        assert_eq!(boolean_from_lines(&lines, "quoted"), Some(false));
        assert_eq!(boolean_from_lines(&lines, "tagged"), Some(false));
        assert_eq!(boolean_from_lines(&lines, "missing"), None);
        assert_eq!(boolean_from_lines(&lines, "plain"), Some(true));
        assert_eq!(boolean_from_lines(&lines, "absent"), None);
    }

    #[test]
    fn a_frontmatter_mapping_needs_an_entry_and_is_not_a_sequence() {
        let block = [
            "hooks:",
            "  PreToolUse:",
            "    - matcher: Bash",
            "      hooks: []",
            "name: guard",
        ];
        assert!(mapping_from_lines(&block, "hooks"));
        let nested_first = ["hooks:", "  - matcher: Bash", "    hooks: []"];
        assert!(!mapping_from_lines(&nested_first, "hooks"));
        let comment_then_block = ["hooks: # guard", "  # the guard", "  PreToolUse: []"];
        assert!(mapping_from_lines(&comment_then_block, "hooks"));
        let comment_then_list = ["hooks: # guard", "  # the guard", "  - matcher: Bash"];
        assert!(!mapping_from_lines(&comment_then_list, "hooks"));
        let flow = ["hooks: {PreToolUse: []}"];
        assert!(mapping_from_lines(&flow, "hooks"));
        assert!(mapping_from_lines(
            &["hooks: {", "  PreToolUse: []", "}"],
            "hooks"
        ));
        assert!(!mapping_from_lines(&["hooks: {", "}"], "hooks"));
        assert!(!mapping_from_lines(&["hooks: { # guard", "}"], "hooks"));
        assert!(!mapping_from_lines(
            &["hooks: {", "  # guard", "  }"],
            "hooks"
        ));
        assert!(!mapping_from_lines(&["hooks: {}"], "hooks"));
        assert!(!mapping_from_lines(&["hooks: { } # empty"], "hooks"));
        assert!(!mapping_from_lines(&["hooks: []"], "hooks"));
        assert!(!mapping_from_lines(&["hooks: some text"], "hooks"));
        assert!(!mapping_from_lines(&["hooks:"], "hooks"));
        assert!(!mapping_from_lines(&["hooks:", "name: next"], "hooks"));
        assert!(!mapping_from_lines(&["hooks: >", "  folded text"], "hooks"));
        assert!(!mapping_from_lines(
            &["hooks:", "  plain continuation"],
            "hooks"
        ));
        let quoted = ["'hooks':", "  PreToolUse: []"];
        assert!(mapping_from_lines(&quoted, "hooks"));
        let nested_only = ["  hooks:", "    PreToolUse: []"];
        assert!(!mapping_from_lines(&nested_only, "hooks"));
        assert!(!mapping_from_lines(&["name: guard"], "hooks"));
    }
}
