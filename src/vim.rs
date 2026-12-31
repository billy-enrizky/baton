//! Modal Vim editing for the composer.
//!
//! Normal mode keeps the cursor on a character: motions stop at the line's
//! last character, `~` toggles its case and advances without crossing a line
//! break, `x` deletes it, and a count before a command repeats it. Every edit
//! keeps one undo snapshot so `u` restores the text and cursor from before it.
//! Insert mode is the composer's usual editing, and Escape enters Normal mode.
//! Keys the normal map does not own (Enter, Tab, Up, PageUp, Escape, Ctrl and
//! Alt chords) fall through to the composer so sending, history, and switching
//! still work.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Largest count a normal-mode command accepts, so a digit storm cannot spin.
pub const MAX_COUNT: usize = 9999;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VimMode {
    #[default]
    Insert,
    Normal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VimUndo {
    input: String,
    cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VimState {
    pub enabled: bool,
    pub mode: VimMode,
    count: Option<usize>,
    undo: Option<VimUndo>,
}

impl VimState {
    /// Enabling starts in normal mode; disabling returns to insert semantics
    /// and drops any pending count or snapshot.
    pub fn from_enabled(enabled: bool) -> Self {
        Self {
            enabled,
            mode: if enabled {
                VimMode::Normal
            } else {
                VimMode::Insert
            },
            count: None,
            undo: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        *self = Self::from_enabled(enabled);
    }

    /// The footer word for the active mode, or `None` when Vim is disabled.
    pub fn label(&self) -> Option<&'static str> {
        self.enabled.then_some(match self.mode {
            VimMode::Normal => "NORMAL",
            VimMode::Insert => "INSERT",
        })
    }

    pub fn count(&self) -> Option<usize> {
        self.count
    }

    pub fn has_undo(&self) -> bool {
        self.undo.is_some()
    }

    /// `i`, `a`, and a fresh composer after a send return to insert mode.
    /// Typed insertion is not tracked by the single normal-mode snapshot, so
    /// leaving normal mode drops it.
    pub fn enter_insert(&mut self) {
        if self.enabled {
            self.mode = VimMode::Insert;
            self.count = None;
            self.undo = None;
        }
    }

    /// Escape from insert mode leaves the cursor on the character before the
    /// caret, the way Codex's composer does. The motion never crosses a line
    /// break, so a caret at the start of a line stays at its start.
    pub fn enter_normal(&mut self, input: &str, cursor: &mut usize) {
        if !self.enabled {
            return;
        }
        let chars: Vec<char> = input.chars().collect();
        let at = (*cursor).min(chars.len());
        let start = line_start(&chars, at);
        *cursor = if at > start { at - 1 } else { start };
        self.mode = VimMode::Normal;
        self.count = None;
    }

    /// Applies one normal-mode key. Returns `false` when the key belongs to
    /// the composer (Enter, Tab, arrows up and down, paging, Escape, and Ctrl
    /// or Alt chords).
    pub fn handle_normal_key(
        &mut self,
        input: &mut String,
        cursor: &mut usize,
        key: &KeyEvent,
    ) -> bool {
        if !self.enabled || self.mode != VimMode::Normal {
            return false;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        let character = match key.code {
            KeyCode::Char(character) => character,
            KeyCode::Left | KeyCode::Backspace => 'h',
            KeyCode::Right => 'l',
            KeyCode::Home => '0',
            KeyCode::End => '$',
            KeyCode::Delete => 'x',
            KeyCode::Esc
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown => {
                self.count = None;
                return false;
            }
            _ => {
                self.count = None;
                return true;
            }
        };
        self.handle_normal_char(character, input, cursor);
        true
    }

    fn handle_normal_char(&mut self, character: char, input: &mut String, cursor: &mut usize) {
        let chars: Vec<char> = input.chars().collect();
        let at = normal_clamp(&chars, (*cursor).min(chars.len()));
        if let Some(digit) = character.to_digit(10) {
            if digit != 0 || self.count.is_some() {
                self.count = Some(
                    self.count
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(digit as usize)
                        .min(MAX_COUNT),
                );
                *cursor = at;
                return;
            }
        }
        let count = self.count.take().unwrap_or(1);
        let mut next = at;
        match character {
            'i' => {
                self.mode = VimMode::Insert;
                self.undo = None;
            }
            'a' => {
                next = at.saturating_add(1).min(line_end(&chars, at));
                self.mode = VimMode::Insert;
                self.undo = None;
            }
            'h' => next = at.saturating_sub(count).max(line_start(&chars, at)),
            'l' => next = at.saturating_add(count).min(last_char(&chars, at)),
            '0' => next = line_start(&chars, at),
            '$' => next = last_char(&chars, at),
            'w' => {
                for _ in 0..count {
                    next = word_forward(&chars, next);
                }
            }
            'b' => {
                for _ in 0..count {
                    next = word_backward(&chars, next);
                }
            }
            'x' => {
                next = self.delete_chars(&chars, at, count, input);
            }
            '~' => {
                next = self.toggle_chars(&chars, at, count, input);
            }
            'u' => {
                if let Some(undo) = self.undo.take() {
                    *input = undo.input;
                    let restored: Vec<char> = input.chars().collect();
                    next = normal_clamp(&restored, undo.cursor);
                }
            }
            _ => {}
        }
        *cursor = next;
    }

    fn delete_chars(
        &mut self,
        chars: &[char],
        at: usize,
        count: usize,
        input: &mut String,
    ) -> usize {
        let end = line_end(chars, at);
        let delete = count.min(end.saturating_sub(at));
        if delete == 0 {
            return at;
        }
        let before = VimUndo {
            input: input.clone(),
            cursor: at,
        };
        let mut edited = chars.to_vec();
        edited.drain(at..at + delete);
        *input = edited.iter().collect();
        self.undo = Some(before);
        normal_clamp(&edited, at)
    }

    fn toggle_chars(
        &mut self,
        chars: &[char],
        at: usize,
        count: usize,
        input: &mut String,
    ) -> usize {
        let end = line_end(chars, at);
        let toggled = count.min(end.saturating_sub(at));
        if toggled == 0 {
            return at;
        }
        let before = VimUndo {
            input: input.clone(),
            cursor: at,
        };
        let mut edited = chars.to_vec();
        for character in edited.iter_mut().skip(at).take(toggled) {
            *character = toggle_case(*character);
        }
        *input = edited.iter().collect();
        self.undo = Some(before);
        normal_clamp(&edited, at + toggled - 1)
    }
}

/// Toggles the case of one character. A mapping that would change the
/// character count (`ß` to `SS`) leaves it alone.
fn toggle_case(character: char) -> char {
    let mapped: Vec<char> = if character.is_lowercase() {
        character.to_uppercase().collect()
    } else if character.is_uppercase() {
        character.to_lowercase().collect()
    } else {
        return character;
    };
    match mapped.as_slice() {
        [single] => *single,
        _ => character,
    }
}

fn line_start(chars: &[char], cursor: usize) -> usize {
    let cursor = cursor.min(chars.len());
    chars[..cursor]
        .iter()
        .rposition(|character| *character == '\n')
        .map(|index| index + 1)
        .unwrap_or(0)
}

fn line_end(chars: &[char], cursor: usize) -> usize {
    let cursor = cursor.min(chars.len());
    chars[cursor..]
        .iter()
        .position(|character| *character == '\n')
        .map(|index| cursor + index)
        .unwrap_or(chars.len())
}

/// Last position a normal cursor may take on its line: the last character,
/// or the line start when the line is empty.
fn last_char(chars: &[char], cursor: usize) -> usize {
    let start = line_start(chars, cursor);
    let end = line_end(chars, cursor);
    if end > start {
        end - 1
    } else {
        start
    }
}

/// Normal mode keeps the cursor on a character: a line with text accepts
/// positions up to its last character, an empty line only its start.
fn normal_clamp(chars: &[char], cursor: usize) -> usize {
    let cursor = cursor.min(chars.len());
    let start = line_start(chars, cursor);
    let end = line_end(chars, cursor);
    if end > start {
        cursor.clamp(start, end - 1)
    } else {
        start
    }
}

fn word_forward(chars: &[char], cursor: usize) -> usize {
    let start = line_start(chars, cursor);
    let end = line_end(chars, cursor);
    if end <= start {
        return start;
    }
    let mut at = cursor.min(end - 1);
    while at < end && chars[at].is_whitespace() {
        at += 1;
    }
    while at < end && !chars[at].is_whitespace() {
        at += 1;
    }
    while at < end && chars[at].is_whitespace() {
        at += 1;
    }
    at.min(end - 1)
}

fn word_backward(chars: &[char], cursor: usize) -> usize {
    let start = line_start(chars, cursor);
    let end = line_end(chars, cursor);
    let mut at = cursor.min(end);
    while at > start && chars[at - 1].is_whitespace() {
        at -= 1;
    }
    while at > start && !chars[at - 1].is_whitespace() {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(state: &mut VimState, input: &mut String, cursor: &mut usize, code: KeyCode) {
        let consumed =
            state.handle_normal_key(input, cursor, &KeyEvent::new(code, KeyModifiers::NONE));
        assert!(consumed, "{code:?} should be handled in normal mode");
    }

    fn type_chars(state: &mut VimState, input: &mut String, cursor: &mut usize, keys: &str) {
        for character in keys.chars() {
            press(state, input, cursor, KeyCode::Char(character));
        }
    }

    fn normal(input: &str, cursor: usize) -> (VimState, String, usize) {
        let mut state = VimState::from_enabled(true);
        state.mode = VimMode::Normal;
        (state, input.to_string(), cursor)
    }

    #[test]
    fn enabling_starts_in_normal_and_disabling_returns_insert() {
        let enabled = VimState::from_enabled(true);
        assert_eq!(enabled.mode, VimMode::Normal);
        assert_eq!(enabled.label(), Some("NORMAL"));
        let disabled = VimState::from_enabled(false);
        assert_eq!(disabled.mode, VimMode::Insert);
        assert_eq!(disabled.label(), None);
        let mut state = VimState::from_enabled(true);
        state.set_enabled(false);
        assert_eq!(state, VimState::from_enabled(false));
    }

    #[test]
    fn escape_from_insert_lands_on_the_previous_character_inside_the_line() {
        let mut state = VimState::from_enabled(true);
        state.mode = VimMode::Insert;
        let mut cursor = 5;
        state.enter_normal("hello", &mut cursor);
        assert_eq!((state.mode, cursor), (VimMode::Normal, 4));

        let mut cursor = 4;
        state.enter_normal("abc\ndef", &mut cursor);
        assert_eq!(cursor, 4, "a caret at the start of a line stays there");

        let mut cursor = 0;
        state.enter_normal("abc", &mut cursor);
        assert_eq!(cursor, 0);

        let mut cursor = 7;
        state.enter_normal("abc\ndef", &mut cursor);
        assert_eq!(cursor, 6);

        let mut state = VimState::from_enabled(false);
        let mut cursor = 3;
        state.enter_normal("abc", &mut cursor);
        assert_eq!((state.mode, cursor), (VimMode::Insert, 3));
    }

    #[test]
    fn insert_and_append_switch_back_to_insert_mode() {
        let (mut state, mut input, mut cursor) = normal("abc", 1);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('i'));
        assert_eq!(
            (state.mode, cursor, input.as_str()),
            (VimMode::Insert, 1, "abc")
        );

        let (mut state, mut input, mut cursor) = normal("abc", 1);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('a'));
        assert_eq!((state.mode, cursor), (VimMode::Insert, 2));

        let (mut state, mut input, mut cursor) = normal("abc", 2);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('a'));
        assert_eq!(
            cursor, 3,
            "append at the last character puts the caret at line end"
        );
    }

    #[test]
    fn horizontal_motions_stay_inside_the_line() {
        let (mut state, mut input, mut cursor) = normal("abc\ndef", 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('l'));
        assert_eq!(cursor, 1);
        type_chars(&mut state, &mut input, &mut cursor, "5l");
        assert_eq!(cursor, 2, "l stops on the last character of the line");
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('$'));
        assert_eq!(cursor, 2);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('0'));
        assert_eq!(cursor, 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('h'));
        assert_eq!(cursor, 0, "h stops at line start");

        let (mut state, mut input, mut cursor) = normal("abc\ndef", 4);
        type_chars(&mut state, &mut input, &mut cursor, "2l");
        assert_eq!(cursor, 6);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('0'));
        assert_eq!(cursor, 4, "0 uses the current line");
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('$'));
        assert_eq!(cursor, 6);
    }

    #[test]
    fn word_motions_skip_whitespace_inside_the_line() {
        let (mut state, mut input, mut cursor) = normal("foo  bar baz", 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('w'));
        assert_eq!(cursor, 5);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('w'));
        assert_eq!(cursor, 9);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('w'));
        assert_eq!(cursor, 11, "w stays on the last character at the line end");
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('b'));
        assert_eq!(cursor, 9);
        type_chars(&mut state, &mut input, &mut cursor, "2b");
        assert_eq!(cursor, 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('b'));
        assert_eq!(cursor, 0);
    }

    #[test]
    fn counts_accumulate_and_stay_bounded() {
        let (mut state, mut input, mut cursor) = normal("abcdefghijklmnopqrstuvwxyz", 0);
        type_chars(&mut state, &mut input, &mut cursor, "12l");
        assert_eq!(cursor, 12);
        assert_eq!(state.count(), None);

        let (mut state, mut input, mut cursor) = normal("abc    def", 0);
        type_chars(&mut state, &mut input, &mut cursor, "20l");
        assert_eq!(
            cursor, 9,
            "a zero after a count extends it instead of going to line start"
        );
        assert_eq!(state.count(), None);

        let (mut state, mut input, mut cursor) = normal("abc", 0);
        type_chars(&mut state, &mut input, &mut cursor, "99999x");
        assert_eq!(state.count, None);
        assert_eq!(input, "");
        assert_eq!(cursor, 0);
    }

    #[test]
    fn x_deletes_count_characters_up_to_the_line_end() {
        let (mut state, mut input, mut cursor) = normal("abc def\nnext", 1);
        type_chars(&mut state, &mut input, &mut cursor, "3x");
        assert_eq!(input, "adef\nnext");
        assert_eq!(cursor, 1);

        let (mut state, mut input, mut cursor) = normal("ab\ncd", 1);
        type_chars(&mut state, &mut input, &mut cursor, "9x");
        assert_eq!(input, "a\ncd", "delete stops at the newline");
        assert_eq!(cursor, 0);

        let (mut state, mut input, mut cursor) = normal("\nnext", 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('x'));
        assert_eq!(input, "\nnext");
        assert!(!state.has_undo());
    }

    #[test]
    fn tilde_toggles_case_advances_and_never_crosses_a_newline() {
        let (mut state, mut input, mut cursor) = normal("abc def\nnext", 0);
        type_chars(&mut state, &mut input, &mut cursor, "5~");
        assert_eq!(input, "ABC Def\nnext");
        assert_eq!(cursor, 4, "the cursor lands on the last toggled character");

        let (mut state, mut input, mut cursor) = normal("ab\ncd", 0);
        type_chars(&mut state, &mut input, &mut cursor, "9~");
        assert_eq!(input, "AB\ncd");
        assert_eq!(cursor, 1);

        let (mut state, mut input, mut cursor) = normal("é1", 0);
        type_chars(&mut state, &mut input, &mut cursor, "~");
        assert_eq!(input, "É1");
        assert_eq!(cursor, 0);

        let (mut state, mut input, mut cursor) = normal("ß", 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('~'));
        assert_eq!(
            input, "ß",
            "a mapping that changes the character count is skipped"
        );
        assert!(
            state.has_undo(),
            "the character was still part of the change"
        );
        assert_eq!(cursor, 0);
    }

    #[test]
    fn undo_restores_the_text_and_cursor_before_the_last_edit() {
        let (mut state, mut input, mut cursor) = normal("abc def", 2);
        type_chars(&mut state, &mut input, &mut cursor, "2x");
        assert_eq!(input, "abdef");
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('u'));
        assert_eq!((input.as_str(), cursor), ("abc def", 2));

        let (mut state, mut input, mut cursor) = normal("abc", 0);
        type_chars(&mut state, &mut input, &mut cursor, "~");
        assert_eq!(input, "Abc");
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('u'));
        assert_eq!((input.as_str(), cursor), ("abc", 0));
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('u'));
        assert_eq!(input, "abc", "a second undo is a no-op");

        let (mut state, mut input, mut cursor) = normal("abc", 0);
        type_chars(&mut state, &mut input, &mut cursor, "xu");
        assert_eq!(input, "abc");
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('i'));
        assert!(!state.has_undo(), "entering insert mode drops the snapshot");
    }

    #[test]
    fn unknown_characters_are_swallowed_in_normal_mode() {
        let (mut state, mut input, mut cursor) = normal("abc", 1);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('z'));
        assert_eq!((input.as_str(), cursor), ("abc", 1));
        type_chars(&mut state, &mut input, &mut cursor, "2z");
        assert_eq!(state.count(), None);
    }

    #[test]
    fn composer_keys_fall_through_without_editing() {
        let (mut state, mut input, mut cursor) = normal("abc", 1);
        for code in [
            KeyCode::Esc,
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::PageUp,
            KeyCode::PageDown,
        ] {
            assert!(
                !state.handle_normal_key(
                    &mut input,
                    &mut cursor,
                    &KeyEvent::new(code, KeyModifiers::NONE)
                ),
                "{code:?} belongs to the composer"
            );
        }
        for key in [
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT),
        ] {
            assert!(!state.handle_normal_key(&mut input, &mut cursor, &key));
        }
        assert_eq!((input.as_str(), cursor), ("abc", 1));
    }

    #[test]
    fn arrow_and_delete_keys_map_to_their_normal_commands() {
        let (mut state, mut input, mut cursor) = normal("abc", 1);
        press(&mut state, &mut input, &mut cursor, KeyCode::Right);
        assert_eq!(cursor, 2);
        press(&mut state, &mut input, &mut cursor, KeyCode::Left);
        assert_eq!(cursor, 1);
        press(&mut state, &mut input, &mut cursor, KeyCode::Home);
        assert_eq!(cursor, 0);
        press(&mut state, &mut input, &mut cursor, KeyCode::End);
        assert_eq!(cursor, 2);
        press(&mut state, &mut input, &mut cursor, KeyCode::Backspace);
        assert_eq!(cursor, 1);
        assert_eq!(input, "abc", "backspace moves instead of deleting");
        press(&mut state, &mut input, &mut cursor, KeyCode::Delete);
        assert_eq!(input, "ac");
        assert_eq!(cursor, 1);
    }

    #[test]
    fn insert_mode_and_disabled_vim_ignore_normal_keys() {
        let mut state = VimState::from_enabled(true);
        state.enter_insert();
        let mut input = "abc".to_string();
        let mut cursor = 1;
        assert!(!state.handle_normal_key(
            &mut input,
            &mut cursor,
            &KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)
        ));
        assert_eq!(input, "abc");

        let mut state = VimState::from_enabled(false);
        assert!(!state.handle_normal_key(
            &mut input,
            &mut cursor,
            &KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)
        ));
        assert_eq!(input, "abc");
    }

    #[test]
    fn a_cursor_loaded_at_line_end_is_clamped_before_the_next_command() {
        let (mut state, mut input, mut cursor) = normal("abc", 3);
        press(&mut state, &mut input, &mut cursor, KeyCode::Char('x'));
        assert_eq!(input, "ab");
        assert_eq!(cursor, 1);
    }
}
