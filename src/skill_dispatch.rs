use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

use crate::types::ProviderId;

/// A Claude skill the composer knows about. `path` is the instructions file
/// inside the skill directory: Claude's Skill tool refuses a
/// `user_invocation_only` skill, so an earlier mention names that file
/// directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchSkill {
    pub name: String,
    pub path: std::path::PathBuf,
    pub user_invocation_only: bool,
}

#[derive(Debug)]
struct Mention {
    /// Byte offset in the prompt. A mention from a citation comment carries the
    /// start of its citation block so it orders after the prose before it.
    start: usize,
    end: usize,
    name: String,
    from_comment: bool,
    ordinal: usize,
}

/// Byte ranges of the prompt lines that carry a Markdown blockquote marker:
/// up to three leading spaces then `>`. A quoted reply pasted above a
/// question keeps a skill name inside the quote from dispatching the skill.
fn blockquote_line_ranges(prompt: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut line_start = 0usize;
    for line in prompt.split_inclusive('\n') {
        let body = line
            .strip_suffix('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .unwrap_or(line);
        if blockquote_line(body) {
            ranges.push((line_start, line_start + line.len()));
        }
        line_start += line.len();
    }
    ranges
}

fn blockquote_line(line: &str) -> bool {
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    spaces <= 3 && line.as_bytes().get(spaces) == Some(&b'>')
}

/// A container open across Markdown lines: a blockquote marker, the column
/// width of a list item's content, or the four-column prefix of a list item
/// whose first line the renderer recovers as prose.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkdownContainer {
    Blockquote,
    Indent(usize),
    RecoveredListCode,
}

impl MarkdownContainer {
    fn width(self) -> usize {
        match self {
            MarkdownContainer::Blockquote => 0,
            MarkdownContainer::Indent(width) => width,
            MarkdownContainer::RecoveredListCode => 4,
        }
    }
}

fn expand_markdown_tabs(line: &str) -> Cow<'_, str> {
    let source = line.strip_suffix('\r').unwrap_or(line);
    if !source.contains('\t') {
        return Cow::Borrowed(source);
    }
    let mut expanded = String::with_capacity(source.len());
    let mut column = 0usize;
    for character in source.chars() {
        if character == '\t' {
            let spaces = 4 - column % 4;
            for _ in 0..spaces {
                expanded.push(' ');
            }
            column += spaces;
        } else {
            expanded.push(character);
            column += 1;
        }
    }
    Cow::Owned(expanded)
}

fn markdown_indent(source: &str, position: usize) -> usize {
    if position >= source.len() {
        return 0;
    }
    source[position..]
        .bytes()
        .take_while(|byte| *byte == b' ')
        .count()
}

fn blockquote_content_start(source: &str, marker: usize) -> usize {
    let width = if source.as_bytes().get(marker + 1) == Some(&b' ') {
        2
    } else {
        1
    };
    (marker + width).min(source.len())
}

/// The column where this line's content starts after matching the open
/// containers, and how many containers matched. A blank line ends an item that
/// held only its marker: `blank_ends_item_at` is that container's depth.
fn match_markdown_containers(
    source: &str,
    containers: &[MarkdownContainer],
    blank_ends_item_at: Option<usize>,
) -> (usize, usize) {
    let mut position = 0usize;
    let mut matched = 0usize;
    for container in containers {
        let indent = markdown_indent(source, position);
        let rest = &source[(position + indent).min(source.len())..];
        if *container == MarkdownContainer::Blockquote {
            if indent > 3 || !rest.starts_with('>') {
                break;
            }
            position = blockquote_content_start(source, position + indent);
        } else if rest.is_empty() {
            if blank_ends_item_at == Some(matched) {
                break;
            }
        } else if indent >= container.width() {
            position += container.width();
        } else {
            break;
        }
        matched += 1;
    }
    (position, matched)
}

/// A fence opener's marker and run length. A backtick fence's info string
/// cannot hold a backtick, so "```a```" is a code span.
fn fence_opener(content: &str) -> Option<(char, usize)> {
    let bytes = content.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|byte| **byte == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && content[count..].contains('`') {
        return None;
    }
    Some((first as char, count))
}

/// A fence closer: three or more of the same marker then spaces only.
fn fence_closer(content: &str) -> Option<(char, usize)> {
    let bytes = content.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|byte| **byte == first).count();
    if count < 3 || content[count..].bytes().any(|byte| byte != b' ') {
        return None;
    }
    Some((first as char, count))
}

fn thematic_break(content: &str) -> bool {
    let mut characters = content.chars();
    let Some(marker) = characters.next() else {
        return false;
    };
    if !matches!(marker, '-' | '*' | '_') {
        return false;
    }
    let mut count = 1usize;
    for character in characters {
        if character == marker {
            count += 1;
        } else if character != ' ' {
            return false;
        }
    }
    count >= 3
}

struct ListMarker {
    width: usize,
    padding: usize,
    empty: bool,
    ordered_start: Option<u32>,
}

fn list_marker(content: &str) -> Option<ListMarker> {
    let bytes = content.as_bytes();
    let first = *bytes.first()?;
    let (marker_len, ordered_start) = if matches!(first, b'-' | b'+' | b'*') {
        (1usize, None)
    } else {
        let digits = bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let delimiter = *bytes.get(digits)?;
        if delimiter != b'.' && delimiter != b')' {
            return None;
        }
        (digits + 1, content[..digits].parse::<u32>().ok())
    };
    let padding = bytes[marker_len..]
        .iter()
        .take_while(|byte| **byte == b' ')
        .count();
    let after = marker_len + padding;
    if padding == 0 && after < content.len() {
        return None;
    }
    let empty = after >= content.len();
    let width = if empty || padding > 4 {
        marker_len + 1
    } else {
        marker_len + padding
    };
    Some(ListMarker {
        width,
        padding,
        empty,
        ordered_start,
    })
}

fn atx_heading(content: &str) -> bool {
    let hashes = content.bytes().take_while(|byte| *byte == b'#').count();
    (1..=6).contains(&hashes) && matches!(content.as_bytes().get(hashes), None | Some(b' '))
}

fn setext_underline(content: &str) -> bool {
    let trimmed = content.trim_end_matches(' ');
    !trimmed.is_empty()
        && (trimmed.bytes().all(|byte| byte == b'=') || trimmed.bytes().all(|byte| byte == b'-'))
}

/// What ends a paragraph, so a line starting with one is never its lazy
/// continuation.
fn paragraph_interruption(content: &str) -> bool {
    content.starts_with('>')
        || fence_opener(content).is_some()
        || list_marker(content).is_some()
        || atx_heading(content)
        || thematic_break(content)
}

/// The byte length of a footnote definition label (`[^label]: `), the shape
/// the renderer turns into four columns of container.
fn footnote_definition(content: &str) -> Option<usize> {
    if !content.starts_with("[^") {
        return None;
    }
    let bytes = content.as_bytes();
    let mut index = 2usize;
    let mut atoms = 0usize;
    while index < bytes.len() && atoms < 999 {
        let character = content[index..].chars().next()?;
        if character == '\\' {
            let next = content[index + 1..].chars().next();
            index += if matches!(next, Some('[' | ']')) {
                2
            } else {
                1
            };
        } else if matches!(character, ' ' | '\t' | '\r' | '\n' | '[' | ']') {
            break;
        } else {
            index += character.len_utf8();
        }
        atoms += 1;
    }
    if atoms == 0 {
        return None;
    }
    let rest = content[index..].strip_prefix("]:")?;
    let spaces = rest.bytes().take_while(|byte| *byte == b' ').count();
    Some(index + 2 + spaces)
}

fn table_delimiter_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^\|? *:?-+:? *(?:\| *:?-+:? *)*\|? *$").expect("table delimiter regex")
    })
}

fn table_column_count(row: &str) -> usize {
    let trimmed = row.trim_end();
    let bytes = trimmed.as_bytes();
    let mut columns = 1usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 1 < bytes.len()
            && matches!(bytes[index + 1], b'\\' | b'|')
        {
            index += 2;
            continue;
        }
        if bytes[index] == b'|' && index > 0 && index < bytes.len() - 1 {
            columns += 1;
        }
        index += 1;
    }
    columns
}

fn is_table_delimiter(header: &str, line: &str) -> bool {
    matches!(line.as_bytes().first(), Some(b'|' | b':' | b'-' | b' '))
        && header.trim_end() != "|"
        && (line.contains('|') || line.contains(':'))
        && table_delimiter_regex().is_match(line)
        && table_column_count(line) == table_column_count(header)
}

/// List recovery prefixes the first line as prose. A table delimiter or a
/// setext underline can still turn that first block into a table or heading,
/// which the renderer leaves literal.
fn recovered_list_starts_with_paragraph(
    lines: &[&str],
    index: usize,
    header: &str,
    containers: &[MarkdownContainer],
) -> bool {
    for (offset, line) in lines[index + 1..].iter().enumerate() {
        let source = expand_markdown_tabs(line);
        let (position, matched) = match_markdown_containers(&source, containers, None);
        if matched < containers.len() {
            break;
        }
        let indent = markdown_indent(&source, position);
        let content = &source[(position + indent).min(source.len())..];
        if content.is_empty() || indent < 4 {
            break;
        }
        if indent >= 8 {
            continue;
        }
        if setext_underline(content) {
            return false;
        }
        if paragraph_interruption(content) || footnote_definition(content).is_some() {
            break;
        }
        if offset == 0 && is_table_delimiter(&format!("x {header}"), content) {
            return false;
        }
    }
    true
}

/// Byte ranges of inline code that closes on this line. A backtick run opens a
/// span that the next run of the matching length closes; an escaped opener
/// tick does not start one.
fn inline_code_ranges(line_start: usize, line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'`' {
            let open = index;
            while index < bytes.len() && bytes[index] == b'`' {
                index += 1;
            }
            runs.push((open, index - open));
        } else {
            index += 1;
        }
    }
    if runs.len() < 2 {
        return Vec::new();
    }
    let mut runs_by_length: HashMap<usize, Vec<usize>> = HashMap::new();
    for (run_index, &(_, length)) in runs.iter().enumerate() {
        runs_by_length.entry(length).or_default().push(run_index);
    }
    let mut cursor_by_length: HashMap<usize, usize> = HashMap::new();
    let mut ranges = Vec::new();
    let mut text_start = 0usize;
    let mut run_index = 0usize;
    while run_index < runs.len() {
        let (open, original) = runs[run_index];
        let mut backslashes = 0usize;
        while open > text_start + backslashes && bytes[open - backslashes - 1] == b'\\' {
            backslashes += 1;
        }
        // An escaped backtick is literal outside code spans; only closers keep
        // backslashes literal.
        let ticks = original - (backslashes % 2);
        let candidates = runs_by_length.get(&ticks).map(Vec::as_slice).unwrap_or(&[]);
        let cursor = cursor_by_length.entry(ticks).or_insert(0);
        while *cursor < candidates.len() && candidates[*cursor] <= run_index {
            *cursor += 1;
        }
        let Some(close) = candidates.get(*cursor).copied().filter(|_| ticks > 0) else {
            run_index += 1;
            continue;
        };
        ranges.push((line_start + open, line_start + runs[close].0 + original));
        run_index = close + 1;
        text_start = runs[close].0 + runs[close].1;
    }
    ranges
}

/// Lone CR becomes a line break without changing offsets or splitting CRLF
/// into two line endings.
fn normalize_lone_carriage_returns(text: &str) -> Cow<'_, str> {
    if !text.contains('\r') {
        return Cow::Borrowed(text);
    }
    let mut normalized = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\r' && characters.peek() != Some(&'\n') {
            normalized.push('\n');
        } else {
            normalized.push(character);
        }
    }
    Cow::Owned(normalized)
}

/// Byte ranges of prompt text that is Markdown code: fenced and indented code
/// lines, and inline code that closes on its own line. A `$name` in code is a
/// variable, not a skill mention.
fn markdown_code_ranges(prompt: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if !prompt.contains('`')
        && !prompt.contains("~~~")
        && !prompt.contains("    ")
        && !prompt.contains('\t')
    {
        return ranges;
    }
    let normalized = normalize_lone_carriage_returns(prompt);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut containers: Vec<MarkdownContainer> = Vec::new();
    let mut fence: Option<(char, usize, bool)> = None;
    let mut paragraph = false;
    let mut indented_code = false;
    // The header candidate of a table at this container depth, if any.
    let mut table: Option<(usize, Option<String>)> = None;
    // Depth of an item that has only its marker so far; a blank line next ends it.
    let mut empty_item_depth = 0usize;
    let mut line_start = 0usize;
    for (index, raw) in lines.iter().enumerate() {
        let start = line_start;
        line_start += raw.len() + 1;
        let source = expand_markdown_tabs(raw);
        let container_count = containers.len();
        let (mut position, matched) =
            match_markdown_containers(&source, &containers, empty_item_depth.checked_sub(1));
        empty_item_depth = 0;
        let mut indent = markdown_indent(&source, position);
        let mut content = &source[(position + indent).min(source.len())..];
        let previous_table = table.take();

        if let Some((marker, count, fence_indented)) = fence {
            if matched == containers.len() {
                if content.is_empty() {
                    continue;
                }
                // A fence written inside indented code ends with that code.
                if !fence_indented || indent >= 4 {
                    ranges.push((start, start + raw.len()));
                    if (fence_indented || indent <= 3) && content.starts_with(marker) {
                        if let Some((closer, closer_count)) = fence_closer(content) {
                            if closer == marker && closer_count >= count {
                                fence = None;
                                paragraph = false;
                            }
                        }
                    }
                    continue;
                }
            }
            fence = None;
            paragraph = false;
        }

        if matched < containers.len() {
            let recovered_after_match =
                containers[matched..].contains(&MarkdownContainer::RecoveredListCode);
            if paragraph
                && !content.is_empty()
                && !recovered_after_match
                && (indent >= 4
                    || (!paragraph_interruption(content) && footnote_definition(content).is_none()))
            {
                ranges.extend(inline_code_ranges(start, raw));
                continue;
            }
            containers.truncate(matched);
            paragraph = false;
            indented_code = false;
        }
        // micromark decides this once per line, and not at all on a line that
        // closed a container.
        let interrupts = paragraph || indented_code;
        let closed_container = matched < container_count;

        loop {
            if content.is_empty() {
                paragraph = false;
                break;
            }
            let first = content.as_bytes()[0];
            let opener = if first == b'`' || first == b'~' {
                fence_opener(content)
            } else {
                None
            };
            if indent >= 4 {
                if !paragraph && !closed_container {
                    indented_code = true;
                }
                match (opener, paragraph) {
                    (Some((marker, count)), false) => {
                        fence = Some((marker, count, true));
                        ranges.push((start, start + raw.len()));
                    }
                    (None, false) => ranges.push((start, start + raw.len())),
                    (_, true) => ranges.extend(inline_code_ranges(start, raw)),
                }
                break;
            }
            indented_code = false;
            if let Some((marker, count)) = opener {
                fence = Some((marker, count, false));
                ranges.push((start, start + raw.len()));
                break;
            }
            if content.starts_with('>') {
                containers.push(MarkdownContainer::Blockquote);
                position = blockquote_content_start(&source, position + indent);
                paragraph = false;
                indent = markdown_indent(&source, position);
                content = &source[(position + indent).min(source.len())..];
                continue;
            }
            if thematic_break(content) {
                ranges.push((start, start + raw.len()));
                paragraph = false;
                break;
            }
            if content.starts_with("[^") {
                if let Some(length) = footnote_definition(content) {
                    containers.push(MarkdownContainer::Indent(4));
                    position = (position + indent + length).min(source.len());
                    paragraph = false;
                    indent = markdown_indent(&source, position);
                    content = &source[(position + indent).min(source.len())..];
                    continue;
                }
            }
            if let Some(marker) = list_marker(content) {
                // Only a non-empty item, numbered 1 if ordered, starts a list in
                // the middle of a block.
                let blocked = interrupts
                    && (marker.empty || marker.ordered_start.is_some_and(|number| number != 1));
                if !blocked {
                    let empty_item = marker.empty;
                    let padding = marker.padding;
                    containers.push(MarkdownContainer::Indent(indent + marker.width));
                    if empty_item {
                        empty_item_depth = containers.len();
                    }
                    position = (position + indent + marker.width).min(source.len());
                    paragraph = false;
                    indent = markdown_indent(&source, position);
                    content = &source[(position + indent).min(source.len())..];
                    // The renderer recovers same-line indented list code with
                    // whitespace left in its value.
                    if !empty_item
                        && padding > 5
                        && recovered_list_starts_with_paragraph(&lines, index, content, &containers)
                    {
                        containers.push(MarkdownContainer::RecoveredListCode);
                        ranges.extend(inline_code_ranges(start, raw));
                        paragraph = true;
                        break;
                    }
                    continue;
                }
            }
            let heading = atx_heading(content) || (paragraph && setext_underline(content));
            ranges.extend(inline_code_ranges(start, raw));
            if heading {
                paragraph = false;
            } else if previous_table.as_ref().is_some_and(|(depth, header)| {
                *depth == containers.len()
                    && !closed_container
                    && header
                        .as_deref()
                        .is_none_or(|header| is_table_delimiter(header, content))
            }) {
                table = Some((containers.len(), None));
                paragraph = false;
            } else {
                table = Some((containers.len(), Some(content.to_string())));
                paragraph = true;
            }
            break;
        }
    }
    ranges
}

fn mentions_in_text(
    text: &str,
    known: &[DispatchSkill],
    skip: &[(usize, usize)],
) -> Vec<(usize, usize, String)> {
    let characters = text.char_indices().collect::<Vec<_>>();
    let blockquoted = blockquote_line_ranges(text);
    let code = markdown_code_ranges(text);
    let mut blockquote_index = 0usize;
    let mut code_index = 0usize;
    let mut skip_index = 0usize;
    let mut mentions = Vec::new();
    for (index, &(byte, character)) in characters.iter().enumerate() {
        if character != '$' {
            continue;
        }
        while skip_index < skip.len() && skip[skip_index].1 <= byte {
            skip_index += 1;
        }
        if skip
            .get(skip_index)
            .is_some_and(|&(start, end)| byte >= start && byte < end)
        {
            continue;
        }
        while blockquote_index < blockquoted.len() && blockquoted[blockquote_index].1 <= byte {
            blockquote_index += 1;
        }
        if blockquoted
            .get(blockquote_index)
            .is_some_and(|&(start, end)| byte >= start && byte < end)
        {
            continue;
        }
        while code_index < code.len() && code[code_index].1 <= byte {
            code_index += 1;
        }
        if code
            .get(code_index)
            .is_some_and(|&(start, end)| byte >= start && byte < end)
        {
            continue;
        }
        if index > 0 && !characters[index - 1].1.is_whitespace() {
            continue;
        }
        let name_start = index + 1;
        let Some(&(_, first)) = characters.get(name_start) else {
            continue;
        };
        if !first.is_ascii_alphanumeric() {
            continue;
        }
        let mut name_end = name_start + 1;
        while let Some(&(_, character)) = characters.get(name_end) {
            if character.is_ascii_alphanumeric() || matches!(character, ':' | '_' | '-') {
                name_end += 1;
            } else {
                break;
            }
        }
        if let Some(&(_, next)) = characters.get(name_end) {
            if !next.is_whitespace() {
                continue;
            }
        }
        let name_end_byte = characters
            .get(name_end)
            .map(|&(byte, _)| byte)
            .unwrap_or(text.len());
        let name = &text[characters[name_start].0..name_end_byte];
        if !name
            .chars()
            .any(|character| character.is_ascii_alphabetic())
        {
            continue;
        }
        if known.iter().any(|skill| skill.name == name) {
            mentions.push((byte, name_end_byte, name.to_string()));
        }
    }
    mentions
}

fn known_mentions(prompt: &str, known: &[DispatchSkill]) -> Vec<Mention> {
    let blocks = crate::assistant_citations::collect_expanded_citation_blocks(prompt);
    let ranges = blocks
        .iter()
        .map(|block| (block.start, block.end))
        .collect::<Vec<_>>();
    let mut mentions = mentions_in_text(prompt, known, &ranges)
        .into_iter()
        .map(|(start, end, name)| Mention {
            start,
            end,
            name,
            from_comment: false,
            ordinal: 0,
        })
        .collect::<Vec<_>>();
    // Quoted assistant text is reference material and never dispatches a
    // skill. A comment is the user's own words, so it can.
    let mut ordinal = 0usize;
    for block in &blocks {
        for citation in &block.citations {
            let Some(comment) = citation.comment.as_deref() else {
                continue;
            };
            for (_, _, name) in mentions_in_text(comment, known, &[]) {
                mentions.push(Mention {
                    start: block.start,
                    end: block.end,
                    name,
                    from_comment: true,
                    ordinal,
                });
                ordinal += 1;
            }
        }
    }
    mentions.sort_by_key(|mention| (mention.start, mention.from_comment, mention.ordinal));
    mentions
}

fn annotated_arguments(
    prompt: &str,
    mentions: &[Mention],
    known: &[DispatchSkill],
    annotated: &mut Vec<String>,
    limit: usize,
) -> String {
    let mut output = String::with_capacity(limit);
    let mut cursor = 0usize;
    for mention in mentions {
        if mention.from_comment {
            continue;
        }
        output.push_str(&prompt[cursor..mention.start]);
        match known.iter().find(|skill| skill.name == mention.name) {
            Some(skill)
                if skill.user_invocation_only
                    && !annotated.iter().any(|name| name == &mention.name) =>
            {
                annotated.push(mention.name.clone());
                output.push_str(&format!(
                    "/{} [The user invoked this skill. Follow the instructions at: {}]",
                    skill.name,
                    skill.path.display()
                ));
            }
            _ => output.push_str(&prompt[mention.start..mention.end]),
        }
        cursor = mention.end;
    }
    output.push_str(&prompt[cursor..limit.min(prompt.len())]);
    output
}

pub fn rewrite_claude_prompt(prompt: &str, known: &[DispatchSkill]) -> String {
    rewrite_claude_prompt_from(prompt, known, 0)
}

pub fn rewrite_claude_prompt_from(
    prompt: &str,
    known: &[DispatchSkill],
    mentions_from: usize,
) -> String {
    let mentions = known_mentions(prompt, known)
        .into_iter()
        .filter(|mention| mention.start >= mentions_from)
        .collect::<Vec<_>>();
    let Some(last) = mentions.last() else {
        return prompt.to_string();
    };
    let mut annotated = vec![last.name.clone()];
    // Claude expands only the trailing skill natively. An earlier mention of a
    // `disable-model-invocation` skill or a `user-invocable-only` override is
    // refused by Claude's Skill tool, so name the instructions file directly
    // once, the way T3's `planClaudeSkillDispatch` does.
    if last.from_comment {
        // The citations block is JSON the model reads as reference data, so
        // nothing is spliced out of it: the slash command goes first and the
        // expanded prompt, block included, follows intact.
        let arguments = annotated_arguments(
            prompt,
            &mentions[..mentions.len() - 1],
            known,
            &mut annotated,
            prompt.len(),
        );
        let arguments = arguments.trim();
        return if arguments.is_empty() {
            format!("/{}", last.name)
        } else {
            format!("/{} {arguments}", last.name)
        };
    }
    let before = annotated_arguments(
        prompt,
        &mentions[..mentions.len() - 1],
        known,
        &mut annotated,
        last.start,
    );
    let ends_with_newline = prompt[..last.start].ends_with('\n');
    let before = before.trim_end();
    let after = prompt[last.end..].trim_start();
    let arguments = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) if ends_with_newline => format!("{before}\n{after}"),
        (false, false) => format!("{before} {after}"),
    };
    if arguments.is_empty() {
        format!("/{}", last.name)
    } else {
        format!("/{} {arguments}", last.name)
    }
}

pub fn prompt_for_provider_from(
    provider: ProviderId,
    prompt: &str,
    current_message: Option<&str>,
) -> String {
    prompt_for_provider_from_in(provider, prompt, current_message, std::path::Path::new(""))
}

pub fn prompt_for_provider_from_in(
    provider: ProviderId,
    prompt: &str,
    current_message: Option<&str>,
    cwd: &std::path::Path,
) -> String {
    let mentions_from = current_message
        .and_then(|text| prompt.rfind(text))
        .unwrap_or(0);
    prompt_for_provider_at(provider, prompt, mentions_from, cwd)
}

/// Rewrites a Claude mention at or after a caller-computed byte offset. A
/// prompt with a protected prefix, such as a role contract before a task,
/// passes the prefix length so only the task text can dispatch a skill.
pub fn prompt_for_provider_at(
    provider: ProviderId,
    prompt: &str,
    mentions_from: usize,
    cwd: &std::path::Path,
) -> String {
    if provider != ProviderId::Claude {
        return prompt.to_string();
    }
    let known = crate::sync::scan_skills_in(cwd)
        .into_iter()
        .filter(|skill| skill.source == "claude" && !crate::sync::skill_hidden_from_user(skill))
        .map(|skill| DispatchSkill {
            name: skill.name,
            path: crate::sync::skill_file_path(&skill.path),
            user_invocation_only: skill.user_invocation_only,
        })
        .collect::<Vec<_>>();
    rewrite_claude_prompt_from(prompt, &known, mentions_from)
}

pub fn prompt_for_provider(provider: ProviderId, prompt: &str) -> String {
    prompt_for_provider_from(provider, prompt, None)
}

/// Builds the one-line goal prefix the TUI, browser submit, queue drain, and
/// schedule triggers put ahead of a prompt. A goal saved before single-line
/// validation may contain newlines; folding them to spaces keeps the `]\n`
/// boundary at the end of the whole prefix so no goal text reads as message.
pub fn goal_prefix(goal: &str) -> String {
    let folded: String = goal
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    format!("[goal: {folded}]\n")
}

/// The message a prompt carries once a goal prefix is removed. A prefix counts
/// only when its goal text is a single line, so literal user text that happens
/// to start with `[goal: ` and spans lines keeps its mentions.
pub fn current_message(prompt: &str) -> &str {
    prompt
        .strip_prefix("[goal: ")
        .and_then(|rest| rest.split_once("]\n"))
        .filter(|(goal, _)| !goal.contains(['\r', '\n']))
        .map(|(_, message)| message)
        .unwrap_or(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(names: &[&str]) -> Vec<DispatchSkill> {
        names
            .iter()
            .map(|name| DispatchSkill {
                name: (*name).to_string(),
                path: std::path::PathBuf::from(format!("/skills/{name}/SKILL.md")),
                user_invocation_only: false,
            })
            .collect()
    }

    fn project_skill(cwd: &std::path::Path, name: &str) {
        let path = cwd.join(".claude").join("skills").join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), "---\nname: test\n---\n").unwrap();
    }

    #[test]
    fn project_skills_are_known_from_the_project_cwd() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "demo");
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, "please $demo this", None, cwd.path()),
            "/demo please this"
        );
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $not-a-project-skill this",
                None,
                cwd.path()
            ),
            "please $not-a-project-skill this"
        );
    }

    #[test]
    fn project_skills_do_not_rewrite_codex_prompts() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "demo");
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Codex, "use $demo", None, cwd.path()),
            "use $demo"
        );
    }

    #[test]
    fn claude_rewrites_a_known_mention_to_a_leading_command() {
        let known = named(&["review"]);
        assert_eq!(
            rewrite_claude_prompt("please $review this change", &known),
            "/review please this change"
        );
        assert_eq!(
            rewrite_claude_prompt("[goal: ship]\n$review this", &known),
            "/review [goal: ship]\nthis"
        );
    }

    #[test]
    fn unknown_mid_word_punctuation_and_digit_only_mentions_are_ignored() {
        let known = named(&["review", "123"]);
        assert_eq!(
            rewrite_claude_prompt("please $unknown this", &known),
            "please $unknown this"
        );
        assert_eq!(
            rewrite_claude_prompt("foo$review this", &known),
            "foo$review this"
        );
        assert_eq!(
            rewrite_claude_prompt("please $review, this", &known),
            "please $review, this"
        );
        assert_eq!(
            rewrite_claude_prompt("please $123 this", &known),
            "please $123 this"
        );
    }

    #[test]
    fn blockquoted_skill_mentions_are_not_dispatched() {
        let known = named(&["review"]);
        for quoted in [
            "> $review this reply",
            "   > $review this reply",
            "> > $review this reply",
            ">> $review this reply",
            "> first line\n> please $review this",
            "> $review this reply\r\nplain tail",
        ] {
            assert_eq!(
                rewrite_claude_prompt(quoted, &known),
                quoted,
                "a quoted mention stays literal in {quoted:?}"
            );
        }
    }

    #[test]
    fn a_real_mention_after_a_blockquote_still_dispatches() {
        let known = named(&["review"]);
        let prompt = "> please $review this reply\n\nnow $review the diff";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/review > please $review this reply\n\nnow the diff"
        );
    }

    #[test]
    fn a_blockquoted_mention_does_not_hide_an_earlier_real_mention() {
        let known = named(&["review"]);
        let prompt = "please $review this\n> quoted $review";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/review please this\n> quoted $review"
        );
    }

    #[test]
    fn a_handoff_history_mention_does_not_dispatch_through_a_quoted_current_message() {
        let known = named(&["review"]);
        let prompt = "history $review\n> quoted $review";
        let current_start = prompt.find("> quoted").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(prompt, &known, current_start),
            prompt
        );
    }

    #[test]
    fn a_project_skill_inside_a_blockquote_stays_literal() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "demo");
        let prompt = "> use $demo here\n\nplease fix the build";
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, prompt, None, cwd.path()),
            prompt
        );
        let with_real = "> use $demo here\n\nplease $demo fix the build";
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, with_real, None, cwd.path()),
            "/demo > use $demo here\n\nplease fix the build"
        );
    }

    #[test]
    fn a_skill_mention_inside_code_stays_literal() {
        let known = named(&["review", "deploy", "ship"]);
        for code in [
            "```sh\necho $deploy now\n```",
            "Why does `echo $deploy now` fail?",
            "Use ``echo $deploy now`` here",
            ">     echo $deploy now",
            "    echo $deploy now",
            "\techo $deploy now",
            "~~~\necho $deploy now\n~~~",
            "````\necho $deploy now\n```\n````",
            "  ```sh\n  echo $deploy now\n  ```",
            "- run:\n  ```sh\n  echo $deploy now\n  ```",
            "```sh\necho $deploy now",
            "p\n1. a\n\n       $deploy now",
            "p\n2. a\n\n       $deploy now",
            "> quote\n\n    $deploy now",
            "- item\n\n      $deploy now",
        ] {
            assert_eq!(
                rewrite_claude_prompt(code, &known),
                code,
                "a code mention stays literal in {code:?}"
            );
        }
        let prompt = "Use $review here\n\nWhy does `echo $deploy now` fail?\n\nthen $ship it";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/ship Use $review here\n\nWhy does `echo $deploy now` fail?\n\nthen it"
        );
        let fenced = "```sh\necho $deploy now\n```\n$ship a fix";
        assert_eq!(
            rewrite_claude_prompt(fenced, &known),
            "/ship ```sh\necho $deploy now\n```\na fix"
        );
        assert_eq!(
            rewrite_claude_prompt("`ls` then $review it", &known),
            "/review `ls` then it"
        );
        let earlier = "$review this\n\n```sh\necho $review\n```";
        assert_eq!(
            rewrite_claude_prompt(earlier, &known),
            "/review this\n\n```sh\necho $review\n```"
        );
    }

    #[test]
    fn an_indented_paragraph_or_list_continuation_still_dispatches() {
        let known = named(&["review"]);
        assert_eq!(
            rewrite_claude_prompt("use it\n    $review now", &known),
            "/review use it now"
        );
        assert_eq!(
            rewrite_claude_prompt("- item\n    $review now", &known),
            "/review - item now"
        );
        assert_eq!(
            rewrite_claude_prompt("- item\n\n    $review now", &known),
            "/review - item now"
        );
        for (prompt, expected) in [
            ("p\n1. a\n    $review now", "/review p\n1. a now"),
            ("p\n2. a\n    $review now", "/review p\n2. a now"),
            ("p\n1. a\n\n    $review now", "/review p\n1. a now"),
            ("> quote\n    $review now", "/review > quote now"),
            ("- item\n\n    $review now", "/review - item now"),
            (
                "-      code $review\n    paragraph $review",
                "/review -      code $review\n    paragraph",
            ),
        ] {
            assert_eq!(
                rewrite_claude_prompt(prompt, &known),
                expected,
                "{prompt:?}"
            );
        }
    }

    #[test]
    fn the_last_known_mention_wins_and_earlier_mentions_stay_in_arguments() {
        let known = named(&["alpha", "beta"]);
        assert_eq!(
            rewrite_claude_prompt("first $alpha then $beta", &known),
            "/beta first $alpha then"
        );
    }

    #[test]
    fn handoff_history_mentions_before_the_current_message_are_ignored() {
        let known = named(&["old", "new"]);
        let prompt = "history $old\ncurrent $new";
        let current_start = prompt.find("current $new").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(prompt, &known, current_start),
            "/new history $old\ncurrent"
        );
    }

    #[test]
    fn a_legacy_multiline_goal_is_folded_into_the_one_line_prefix() {
        let prompt = format!("{}continue", goal_prefix("Ship release\nuse $review later"));
        assert_eq!(current_message(&prompt), "continue");
        let current_start = prompt.find(current_message(&prompt)).unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &named(&["review"]), current_start),
            prompt
        );
    }

    #[test]
    fn literal_goal_like_user_text_keeps_its_mentions() {
        let prompt = "[goal: example\nplease $review this]\ncontinue";
        assert_eq!(current_message(prompt), prompt);
        let current_start = prompt.find(current_message(prompt)).unwrap();
        assert!(
            rewrite_claude_prompt_from(prompt, &named(&["review"]), current_start)
                .starts_with("/review ")
        );
    }

    #[test]
    fn goal_text_mentions_are_not_current_message_mentions() {
        let prompt = format!("{}continue", goal_prefix("use $review when ready"));
        assert_eq!(current_message(&prompt), "continue");
        let current_start = prompt.find(current_message(&prompt)).unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &named(&["review"]), current_start),
            prompt
        );
    }

    fn cited_prompt(text: &str, comment: Option<&str>, prose: &str) -> String {
        let citation = crate::assistant_citations::AssistantCitation {
            environment_id: "environment-1".into(),
            thread_id: "thread-1".into(),
            message_id: "message-1".into(),
            text: text.into(),
            comment: comment.map(str::to_string),
            start: 0,
            end: text.encode_utf16().count() as u64,
            prefix: String::new(),
            suffix: String::new(),
        };
        let marker = crate::assistant_citations::serialize_assistant_citation(&citation);
        crate::assistant_citations::expand_assistant_citations_for_provider(&format!(
            "{prose}{marker}"
        ))
    }

    #[test]
    fn a_skill_named_only_in_quoted_assistant_text_does_not_dispatch() {
        let known = named(&["review"]);
        let expanded = cited_prompt("Please run $review on this reply.", None, "What happened? ");
        assert!(
            expanded.contains("Please run $review on this reply."),
            "{expanded}"
        );
        assert_eq!(rewrite_claude_prompt(&expanded, &known), expanded);
    }

    #[test]
    fn a_skill_named_in_a_citation_comment_dispatches_and_keeps_the_block_intact() {
        let known = named(&["review"]);
        let expanded = cited_prompt(
            "Please run $review on this reply.",
            Some("then run $review for me"),
            "What happened? ",
        );
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/review "), "{rewritten}");
        assert!(rewritten.contains("then run $review for me"), "{rewritten}");
        let block_start = expanded
            .find("\n\n<assistant_citations>")
            .expect("expanded prompt carries the citation block");
        assert!(
            rewritten.ends_with(&expanded[block_start..]),
            "the citation JSON stays byte-identical: {rewritten}"
        );
        assert_eq!(
            crate::assistant_citations::collect_expanded_citation_blocks(&rewritten).len(),
            1
        );
    }

    #[test]
    fn a_prose_mention_still_dispatches_next_to_a_citation() {
        let known = named(&["review"]);
        let expanded = cited_prompt("Assistant said $review.", None, "Please $review this. ");
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/review "), "{rewritten}");
        assert!(rewritten.contains("Assistant said $review."), "{rewritten}");
        assert_eq!(
            crate::assistant_citations::collect_expanded_citation_blocks(&rewritten).len(),
            1
        );
    }

    #[test]
    fn a_comment_mention_wins_over_an_earlier_prose_mention() {
        let known = named(&["alpha", "beta"]);
        let expanded = cited_prompt("quoted $alpha", Some("run $beta now"), "do $alpha ");
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/beta "), "{rewritten}");
        assert!(
            rewritten.contains("do $alpha [assistant-quote-1]"),
            "{rewritten}"
        );
    }

    #[test]
    fn a_blockquoted_skill_in_a_comment_stays_literal() {
        let known = named(&["review"]);
        let expanded = cited_prompt("quoted text", Some("> $review was quoted"), "hello ");
        assert_eq!(rewrite_claude_prompt(&expanded, &known), expanded);
    }

    #[test]
    fn a_comment_target_annotates_earlier_user_only_prose_mentions() {
        let known = vec![
            DispatchSkill {
                name: "alpha".to_string(),
                path: std::path::PathBuf::from("/skills/alpha/SKILL.md"),
                user_invocation_only: true,
            },
            DispatchSkill {
                name: "beta".to_string(),
                path: std::path::PathBuf::from("/skills/beta/SKILL.md"),
                user_invocation_only: false,
            },
        ];
        let expanded = cited_prompt("quoted $alpha", Some("$beta please"), "first $alpha then ");
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/beta "), "{rewritten}");
        assert!(
            rewritten.contains(
                "/alpha [The user invoked this skill. Follow the instructions at: /skills/alpha/SKILL.md]"
            ),
            "{rewritten}"
        );
    }

    #[test]
    fn a_comment_mention_inside_handoff_history_stays_literal() {
        let known = named(&["review"]);
        let history = cited_prompt("quoted", Some("$review"), "history ");
        let prompt = format!("{history}\n\ncurrent message");
        let current_start = prompt.find("current message").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &known, current_start),
            prompt
        );
    }

    #[test]
    fn other_providers_keep_the_prompt_unchanged() {
        assert_eq!(
            prompt_for_provider(ProviderId::Codex, "please $review this"),
            "please $review this"
        );
    }
    #[test]
    fn a_task_offset_keeps_the_role_prefix_out_of_dispatch() {
        let cwd = tempfile::tempdir().unwrap();
        let skill = cwd.path().join(".claude/skills/demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
        let prefix = "Role policy mentions $demo.\n\n";
        let only_role = format!("{prefix}Do the task.");
        assert_eq!(
            prompt_for_provider_at(ProviderId::Claude, &only_role, prefix.len(), cwd.path()),
            only_role
        );
        let with_task = format!("{prefix}Use $demo build the docs.");
        let rewritten =
            prompt_for_provider_at(ProviderId::Claude, &with_task, prefix.len(), cwd.path());
        assert!(rewritten.starts_with("/demo "), "{rewritten}");
        assert!(
            rewritten.contains("Role policy mentions $demo."),
            "{rewritten}"
        );
    }

    #[test]
    fn a_skill_turned_off_in_project_settings_stays_literal() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "overridden-demo");
        let settings = cwd.path().join(".claude").join("settings.json");
        std::fs::write(&settings, r#"{"skillOverrides":{"overridden-demo":"off"}}"#).unwrap();
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $overridden-demo this",
                None,
                cwd.path()
            ),
            "please $overridden-demo this"
        );
        std::fs::write(&settings, r#"{"skillOverrides":{"overridden-demo":"on"}}"#).unwrap();
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $overridden-demo this",
                None,
                cwd.path()
            ),
            "/overridden-demo please this"
        );
    }

    #[test]
    fn a_skill_marked_user_invocable_false_stays_literal() {
        let cwd = tempfile::tempdir().unwrap();
        let skill = cwd.path().join(".claude/skills/agent-only");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: agent-only\nuser-invocable: false # hide\n---\n",
        )
        .unwrap();
        project_skill(cwd.path(), "user-can-run");
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $agent-only this",
                None,
                cwd.path()
            ),
            "please $agent-only this"
        );
        let prompt = "please $agent-only then $user-can-run this";
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, prompt, None, cwd.path()),
            "/user-can-run please $agent-only then this"
        );
    }

    #[test]
    fn a_disable_model_invocation_mention_earlier_than_the_trailing_skill_names_its_file() {
        let cwd = tempfile::tempdir().unwrap();
        let alpha = cwd.path().join(".claude/skills/alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::write(
            alpha.join("SKILL.md"),
            "---\nname: alpha\ndisable-model-invocation: yes\n---\n",
        )
        .unwrap();
        project_skill(cwd.path(), "beta");
        let path = alpha.join("SKILL.md");
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "first $alpha then $beta",
                None,
                cwd.path()
            ),
            format!(
                "/beta first /alpha [The user invoked this skill. Follow the instructions at: {}] then",
                path.display()
            )
        );
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, "please $alpha now", None, cwd.path()),
            "/alpha please now"
        );
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "first $alpha and $alpha then $beta",
                None,
                cwd.path()
            ),
            format!(
                "/beta first /alpha [The user invoked this skill. Follow the instructions at: {}] and $alpha then",
                path.display()
            )
        );
    }

    #[test]
    fn a_user_invocable_only_override_annotates_an_earlier_mention() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "alpha");
        project_skill(cwd.path(), "beta");
        let settings = cwd.path().join(".claude").join("settings.json");
        std::fs::write(
            &settings,
            r#"{"skillOverrides":{"alpha":"user-invocable-only"}}"#,
        )
        .unwrap();
        let path = cwd.path().join(".claude/skills/alpha/SKILL.md");
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "first $alpha then $beta",
                None,
                cwd.path()
            ),
            format!(
                "/beta first /alpha [The user invoked this skill. Follow the instructions at: {}] then",
                path.display()
            )
        );
    }

    #[test]
    fn a_handoff_history_mention_is_not_annotated() {
        let known = vec![
            DispatchSkill {
                name: "alpha".to_string(),
                path: std::path::PathBuf::from("/skills/alpha/SKILL.md"),
                user_invocation_only: true,
            },
            DispatchSkill {
                name: "beta".to_string(),
                path: std::path::PathBuf::from("/skills/beta/SKILL.md"),
                user_invocation_only: false,
            },
        ];
        let prompt = "history $alpha\ncurrent $beta";
        let current_start = prompt.find("current $beta").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(prompt, &known, current_start),
            "/beta history $alpha\ncurrent"
        );
    }
}
