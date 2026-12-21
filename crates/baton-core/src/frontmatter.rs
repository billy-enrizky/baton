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

/// Reads a key's scalar from a frontmatter block. The value may be inline,
/// continue on indented lines, or use a folded (`>`) or literal (`|`) block.
/// The key must start at column zero.
pub fn value_from_lines(lines: &[&str], key: &str) -> Option<String> {
    for (index, line) in lines.iter().enumerate() {
        let Some(rest) = line
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(':'))
        else {
            continue;
        };
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            continue;
        }
        return parse_value(rest, &lines[index + 1..]);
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
    Some(append_continuations(scalar_value(first)?, following))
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
    use super::{scalar_value, value_from_lines};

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
}
