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
    use super::scalar_value;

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
    fn empty_and_block_values_have_no_scalar() {
        for value in ["", "   ", ">", "|", ">-", "|+", ">2"] {
            assert_eq!(scalar_value(value), None, "{value:?}");
        }
        assert_eq!(scalar_value("\"\"").as_deref(), Some(""));
    }
}
