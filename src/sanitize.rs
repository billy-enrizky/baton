use std::borrow::Cow;

pub const REPLACEMENT: char = '\u{fffd}';

pub fn is_forbidden_control(ch: char) -> bool {
    match ch {
        '\n' | '\t' => false,
        '\r' => true,
        ch if (ch as u32) < 0x20 => true,
        '\u{7f}' => true,
        '\u{80}'..='\u{9f}' => true,
        '\u{200b}' | '\u{200c}' | '\u{2060}' => true,
        '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => true,
        _ => false,
    }
}

/// Replaces terminal control characters so provider and child-process text cannot
/// drive the host terminal. Runs on decoded scalars, so UTF-8 stays valid.
pub fn sanitize_terminal_text(input: &str) -> Cow<'_, str> {
    if !input.chars().any(is_forbidden_control) {
        return Cow::Borrowed(input);
    }
    Cow::Owned(
        input
            .chars()
            .map(|ch| {
                if is_forbidden_control(ch) {
                    REPLACEMENT
                } else {
                    ch
                }
            })
            .collect(),
    )
}

/// Removes complete CSI and OSC sequences before the control sanitizer runs.
/// This keeps a provider warning readable instead of turning its escape
/// introducer into a replacement character and leaving the parameters behind.
/// An escape with intermediate bytes (`ESC ( B`, `ESC # 8`, `ESC % G`) is
/// consumed through its final byte, so the final byte cannot leak into text.
/// An interrupted sequence leaves its interrupting byte for the sanitizer.
pub fn strip_terminal_sequences(input: &str) -> Cow<'_, str> {
    if !input.contains('\u{1b}') && !input.contains('\u{9b}') && !input.contains('\u{9d}') {
        return Cow::Borrowed(input);
    }
    let chars: Vec<char> = input.chars().collect();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        index += 1;
        match ch {
            '\u{1b}' => match chars.get(index).copied() {
                Some('[') => index = skip_csi(&chars, index + 1),
                Some(']') => index = skip_string_sequence(&chars, index + 1),
                Some('P' | 'X' | '^' | '_') => index = skip_string_sequence(&chars, index + 1),
                Some('\u{20}'..='\u{2f}') => index = skip_intermediate_escape(&chars, index),
                Some('\u{30}'..='\u{7e}') => index += 1,
                Some(_) | None => {}
            },
            '\u{9b}' => index = skip_csi(&chars, index),
            '\u{9d}' => index = skip_string_sequence(&chars, index),
            _ => output.push(ch),
        }
    }
    Cow::Owned(output)
}

/// An escape with intermediate bytes ends at a final byte in 0x30..0x7e.
fn skip_intermediate_escape(chars: &[char], mut index: usize) -> usize {
    while let Some(&ch) = chars.get(index) {
        match ch {
            '\u{30}'..='\u{7e}' => return index + 1,
            '\u{20}'..='\u{2f}' => index += 1,
            _ => return index,
        }
    }
    index
}

fn skip_csi(chars: &[char], mut index: usize) -> usize {
    while let Some(&ch) = chars.get(index) {
        match ch {
            '\u{40}'..='\u{7e}' => return index + 1,
            '\u{20}'..='\u{3f}' => index += 1,
            _ => return index,
        }
    }
    index
}

/// An OSC, DCS, SOS, PM, or APC body ends at BEL, C1 ST, CAN, SUB, or ESC \.
/// An ESC that does not start ST is left in place so it can begin a new escape.
fn skip_string_sequence(chars: &[char], mut index: usize) -> usize {
    while let Some(&ch) = chars.get(index) {
        match ch {
            '\u{7}' | '\u{9c}' | '\u{18}' | '\u{1a}' => return index + 1,
            '\u{1b}' => {
                return if chars.get(index + 1) == Some(&'\\') {
                    index + 2
                } else {
                    index
                };
            }
            _ => index += 1,
        }
    }
    index
}

/// The end of a complete SGR sequence when it carries only text styling
/// parameters. Cursor moves, private modes, and malformed sequences are not
/// SGR and must not reach the renderer.
fn sgr_end(chars: &[char], mut index: usize) -> Option<usize> {
    while let Some(&ch) = chars.get(index) {
        match ch {
            '\u{30}'..='\u{3b}' => index += 1,
            'm' => return Some(index + 1),
            _ => return None,
        }
    }
    None
}

/// Strips terminal sequences but keeps SGR color, and replaces every other
/// control character. The markdown renderer turns the kept SGR into spans, so
/// a harness's own colors survive while nothing else can drive the terminal.
pub fn sanitize_for_markdown(input: &str) -> Cow<'_, str> {
    if !input.contains('\u{1b}') && !input.contains('\u{9b}') && !input.contains('\u{9d}') {
        return sanitize_terminal_text(input);
    }
    let chars: Vec<char> = input.chars().collect();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        index += 1;
        let push = |output: &mut String, ch: char| {
            output.push(if is_forbidden_control(ch) {
                REPLACEMENT
            } else {
                ch
            });
        };
        match ch {
            '\u{1b}' => match chars.get(index).copied() {
                Some('[') => {
                    if let Some(end) = sgr_end(&chars, index + 1) {
                        output.extend(chars[index - 1..end].iter());
                        index = end;
                    } else {
                        index = skip_csi(&chars, index + 1);
                    }
                }
                Some(']') => index = skip_string_sequence(&chars, index + 1),
                Some('P' | 'X' | '^' | '_') => index = skip_string_sequence(&chars, index + 1),
                Some('\u{20}'..='\u{2f}') => index = skip_intermediate_escape(&chars, index),
                Some('\u{30}'..='\u{7e}') => index += 1,
                Some(_) | None => {}
            },
            '\u{9b}' => {
                if let Some(end) = sgr_end(&chars, index) {
                    output.extend(chars[index - 1..end].iter());
                    index = end;
                } else {
                    index = skip_csi(&chars, index);
                }
            }
            '\u{9d}' => index = skip_string_sequence(&chars, index),
            _ => push(&mut output, ch),
        }
    }
    Cow::Owned(output)
}

/// Strips complete terminal sequences, then replaces every remaining control
/// character. Rendering the accumulated text, not each delta, means a sequence
/// split across two provider updates is still removed.
pub fn sanitize_for_terminal(input: &str) -> Cow<'_, str> {
    match strip_terminal_sequences(input) {
        Cow::Borrowed(text) => sanitize_terminal_text(text),
        Cow::Owned(text) => match sanitize_terminal_text(&text) {
            Cow::Borrowed(_) => Cow::Owned(text),
            Cow::Owned(sanitized) => Cow::Owned(sanitized),
        },
    }
}

/// Replaces terminal controls and line breaks so text stays in one table
/// cell or one notice line.
pub fn sanitize_single_line(input: &str) -> String {
    sanitize_for_terminal(input)
        .chars()
        .map(|ch| if ch == '\n' || ch == '\t' { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_keeps_sgr_and_strips_every_other_sequence() {
        let colored = "\u{1b}[31mred\u{1b}[0m and \u{1b}[1;38;5;208morange\u{1b}[0m";
        assert_eq!(sanitize_for_markdown(colored), colored);
        let mixed = "a\u{1b}[2Kb\u{1b}]0;title\u{7}c\u{1b}[?25l\u{1b}[32mok\u{1b}[0m";
        assert_eq!(sanitize_for_markdown(mixed), "abc\u{1b}[32mok\u{1b}[0m");
        assert_eq!(sanitize_for_markdown("plain"), "plain");
    }

    #[test]
    fn plain_text_is_borrowed_unchanged() {
        let text = "hello world";
        assert!(matches!(sanitize_terminal_text(text), Cow::Borrowed(_)));
        assert_eq!(sanitize_terminal_text(text), text);
    }

    #[test]
    fn single_line_text_replaces_line_breaks_and_controls() {
        assert_eq!(sanitize_single_line("a\nb\tc"), "a b c");
        assert_eq!(sanitize_single_line("a\u{1b}[31mred"), "ared");
        assert_eq!(sanitize_single_line("a\u{7}b"), "a\u{fffd}b");
    }

    #[test]
    fn newline_and_tab_survive() {
        assert_eq!(sanitize_terminal_text("a\n\tb"), "a\n\tb");
    }

    #[test]
    fn escape_introducers_are_replaced_so_no_sequence_can_start() {
        assert_eq!(
            sanitize_terminal_text("a\u{1b}]0;title\u{7}b"),
            "a\u{fffd}]0;title\u{fffd}b"
        );
        assert_eq!(sanitize_terminal_text("\u{1b}[31mred"), "\u{fffd}[31mred");
        assert_eq!(
            sanitize_terminal_text("\u{1b}Pq#0\u{1b}\\"),
            "\u{fffd}Pq#0\u{fffd}\\"
        );
    }

    #[test]
    fn complete_terminal_sequences_are_removed() {
        assert_eq!(
            strip_terminal_sequences("\u{1b}[31m[catellect]\u{1b}[0m warning"),
            "[catellect] warning"
        );
        assert_eq!(
            strip_terminal_sequences("before\u{1b}]0;title\u{7}after"),
            "beforeafter"
        );
        assert_eq!(
            strip_terminal_sequences("before\u{9b}1mred\u{9b}0m"),
            "beforered"
        );
    }

    #[test]
    fn a_rendered_text_strips_a_sequence_split_across_updates() {
        let mut streamed = String::new();
        streamed.push_str("before\u{1b}");
        streamed.push_str("[31m");
        streamed.push_str("red");
        assert_eq!(sanitize_for_terminal(&streamed), "beforered");
        assert_eq!(sanitize_for_terminal("a\u{1b}]0;title\u{7}b"), "ab");
        assert_eq!(sanitize_for_terminal("a\u{1b}Pq\u{9c}b"), "ab");
    }

    #[test]
    fn a_rendered_text_still_replaces_a_lone_control() {
        assert_eq!(sanitize_for_terminal("a\u{7}b"), "a\u{fffd}b");
        assert_eq!(sanitize_for_terminal("a\u{1b}[31mred"), "ared");
    }

    #[test]
    fn intermediate_escapes_do_not_leak_their_final_byte() {
        assert_eq!(strip_terminal_sequences("a\u{1b}(Bbold"), "abold");
        assert_eq!(strip_terminal_sequences("a\u{1b}#8b"), "ab");
        assert_eq!(strip_terminal_sequences("a\u{1b}%Gb"), "ab");
    }

    #[test]
    fn an_interrupted_escape_leaves_its_next_byte() {
        assert_eq!(strip_terminal_sequences("a\u{1b}\u{7}b"), "a\u{7}b");
        // An ESC that ends an OSC starts the next escape instead of being lost.
        assert_eq!(strip_terminal_sequences("a\u{1b}]0;t\u{1b}[31mb"), "ab");
    }

    #[test]
    fn a_string_sequence_ends_at_can_sub_or_c1_st() {
        assert_eq!(strip_terminal_sequences("a\u{1b}]0;t\u{18}b"), "ab");
        assert_eq!(strip_terminal_sequences("a\u{1b}]0;t\u{1a}b"), "ab");
        assert_eq!(strip_terminal_sequences("a\u{1b}Pq\u{9c}b"), "ab");
    }

    #[test]
    fn bell_and_other_c0_are_replaced() {
        assert_eq!(sanitize_terminal_text("ding\u{7}"), "ding\u{fffd}");
        assert_eq!(
            sanitize_terminal_text("a\u{0}b\u{1f}c"),
            "a\u{fffd}b\u{fffd}c"
        );
        assert_eq!(sanitize_terminal_text("a\rb"), "a\u{fffd}b");
    }

    #[test]
    fn del_and_c1_are_replaced() {
        assert_eq!(sanitize_terminal_text("a\u{7f}b"), "a\u{fffd}b");
        assert_eq!(sanitize_terminal_text("a\u{9b}31mb"), "a\u{fffd}31mb");
    }

    #[test]
    fn bidi_and_invisible_controls_are_replaced_but_zwj_survives() {
        assert_eq!(
            sanitize_terminal_text("\u{202e}reversed"),
            "\u{fffd}reversed"
        );
        assert_eq!(sanitize_terminal_text("a\u{200b}b"), "a\u{fffd}b");
        let family = "\u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(sanitize_terminal_text(family), family);
    }

    #[test]
    fn utf8_and_emoji_are_not_split() {
        let text = "héllo 世界 🚀";
        assert_eq!(sanitize_terminal_text(text), text);
        let mixed = format!("{text}\u{1b}[0m");
        let cleaned = sanitize_terminal_text(&mixed);
        assert!(cleaned.starts_with(text));
        assert!(cleaned.is_char_boundary(cleaned.len()));
    }
}
