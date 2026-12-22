//! An interactive terminal pane: one PTY session rendered through a VT parser,
//! with keystrokes encoded back to the child and a resize forwarded to both.

use crate::pty::{PtyExit, PtySession};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::borrow::Cow;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

/// Rows kept above the live screen so long output stays reachable.
pub const TERMINAL_SCROLLBACK_LINES: usize = 2_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    pub query: String,
    pub typing: bool,
    pub case_sensitive: bool,
    pub regex: bool,
    pub error: Option<String>,
    pub missed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyCursor {
    pub row: u16,
    pub col: u16,
    pub anchor: Option<(u16, u16)>,
}

/// The host terminal's cell size in pixels when it reports a pixel geometry.
/// A zero pair means unknown, which leaves the child PTY at zero as before.
fn host_cell_pixels() -> (u16, u16) {
    let Ok(size) = crossterm::terminal::window_size() else {
        return (0, 0);
    };
    if size.columns == 0 || size.rows == 0 {
        return (0, 0);
    }
    (size.width / size.columns, size.height / size.rows)
}

/// The character index of a case-insensitive match. Folding one character can
/// produce several bytes, so the folded bytes map back to the original
/// character index instead of a byte offset.
fn find_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let mut folded = String::new();
    let mut starts: Vec<usize> = Vec::new();
    for (index, character) in haystack.chars().enumerate() {
        let before = folded.len();
        for lower in character.to_lowercase() {
            folded.push(lower);
        }
        for _ in before..folded.len() {
            starts.push(index);
        }
    }
    let byte = folded.find(&needle)?;
    starts.get(byte).copied()
}

/// DECSET 2026 asks the terminal to present the frame atomically. Bytes
/// between the begin and end markers must not be rendered alone, or a frame
/// split across PTY reads flickers half-drawn.
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
const SYNC_END: &[u8] = b"\x1b[?2026l";
/// A frame larger than this is processed instead of held, so a program that
/// opens a frame and never closes it cannot grow the pane without bound.
const SYNC_CARRY_LIMIT: usize = 64 * 1024;

fn last_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .rev()
        .find(|&index| &haystack[index..index + needle.len()] == needle)
}

/// Splits incoming bytes into the prefix the parser may render now and a
/// carry it must wait on: an open synchronized frame, or a suffix that could
/// be the start of a begin marker split across reads.
fn split_synchronized_output(bytes: &[u8]) -> (&[u8], &[u8]) {
    if let Some(open) = last_subslice(bytes, SYNC_BEGIN) {
        let after = open + SYNC_BEGIN.len();
        if last_subslice(&bytes[after..], SYNC_END).is_none() {
            if bytes.len() - open <= SYNC_CARRY_LIMIT {
                return (&bytes[..open], &bytes[open..]);
            }
            return (bytes, &[]);
        }
    }
    for length in (1..SYNC_BEGIN.len()).rev() {
        if bytes.ends_with(&SYNC_BEGIN[..length]) {
            let split = bytes.len() - length;
            return (&bytes[..split], &bytes[split..]);
        }
    }
    (bytes, &[])
}

/// Removes the leading space gutter a terminal app shares across every
/// non-blank line of a selection. Only plain spaces count, a blank line does
/// not set the gutter, and a line shorter than the gutter becomes empty.
fn strip_selection_gutter(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut gutter = usize::MAX;
    for line in &lines {
        let indent = line
            .chars()
            .take_while(|character| *character == ' ')
            .count();
        if indent < line.chars().count() {
            gutter = gutter.min(indent);
        }
    }
    if gutter == usize::MAX || gutter == 0 {
        return text.to_string();
    }
    lines
        .iter()
        .map(|line| line.chars().skip(gutter).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn pane_pixels(cols: u16, rows: u16, cell_pixels: (u16, u16)) -> (u16, u16) {
    (
        cols.saturating_mul(cell_pixels.0),
        rows.saturating_mul(cell_pixels.1),
    )
}

pub struct TerminalPane {
    session: PtySession,
    parser: vt100::Parser,
    rows: u16,
    cols: u16,
    exit: Option<PtyExit>,
    lost_output: bool,
    sync_carry: Vec<u8>,
    scroll: usize,
    copy: Option<CopyCursor>,
    search: Option<SearchState>,
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
}

impl TerminalPane {
    pub fn open(program: &str, args: &[String], cwd: &Path, cols: u16, rows: u16) -> Result<Self> {
        Self::open_with_env(program, args, cwd, &[], cols, rows)
    }

    /// `env` is added after `TERM`, so a caller may override the terminal type.
    pub fn open_with_env(
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        cols: u16,
        rows: u16,
    ) -> Result<Self> {
        Self::open_with_env_and_history(program, args, cwd, env, "", cols, rows)
    }

    /// Opens a pane with a plaintext snapshot already in its scrollback. The
    /// snapshot is sanitized before it reaches the parser, so a record edited
    /// on disk cannot drive the host terminal.
    pub fn open_with_env_and_history(
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        scrollback: &str,
        cols: u16,
        rows: u16,
    ) -> Result<Self> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let mut environment = vec![("TERM".to_string(), "xterm-256color".to_string())];
        environment.extend(env.iter().cloned());
        let cell_pixels = host_cell_pixels();
        let session = PtySession::open(
            program,
            args,
            cwd,
            &environment,
            cols,
            rows,
            pane_pixels(cols, rows, cell_pixels),
        )?;
        let mut parser =
            vt100::Parser::new(nonzero(rows), nonzero(cols), TERMINAL_SCROLLBACK_LINES);
        let history = crate::sanitize::sanitize_for_terminal(scrollback);
        if !history.is_empty() {
            parser.process(history.as_bytes());
            if !history.ends_with('\n') {
                parser.process(b"\r\n");
            }
        }
        Ok(Self {
            session,
            parser,
            rows,
            cols,
            exit: None,
            lost_output: false,
            sync_carry: Vec::new(),
            scroll: 0,
            copy: None,
            search: None,
            program: program.to_string(),
            args: args.to_vec(),
            cwd: cwd.to_path_buf(),
            env: env.to_vec(),
        })
    }

    /// The directory this pane was started in.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// Starts the same command again in another directory. The caller keeps
    /// this pane until the new one opens, so a failed restart loses nothing.
    pub fn restart_at(&self, cwd: &Path) -> Result<Self> {
        Self::open_with_env(
            &self.program,
            &self.args,
            cwd,
            &self.env,
            self.cols,
            self.rows,
        )
    }

    /// Wakes a waiter when the pane's reader buffers output or the child closes.
    pub fn output_notify(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.session.output_notify()
    }

    /// Feeds new child output to the parser and records the exit status once.
    /// Returns whether output or an exit changed the rendered pane.
    pub fn pump(&mut self) -> Result<bool> {
        let (mut bytes, truncated) = self.session.take_output();
        let mut changed = truncated;
        if truncated {
            // The pane fell behind and lost bytes, so the parsed screen no
            // longer describes the child. Reset rather than show a gap.
            self.parser = vt100::Parser::new(
                nonzero(self.rows),
                nonzero(self.cols),
                TERMINAL_SCROLLBACK_LINES,
            );
            self.scroll = 0;
            self.sync_carry.clear();
        }
        if self.lost_output != truncated {
            changed = true;
        }
        self.lost_output = truncated;
        if !self.sync_carry.is_empty() {
            let mut joined = std::mem::take(&mut self.sync_carry);
            joined.append(&mut bytes);
            bytes = joined;
        }
        let exited = if self.exit.is_none() {
            self.session.try_wait()?
        } else {
            None
        };
        let finished = self.exit.is_some() || exited.is_some();
        if !bytes.is_empty() {
            if finished {
                self.parser.process(&bytes);
                changed = true;
            } else {
                let (ready, carry) = split_synchronized_output(&bytes);
                let carry = carry.to_vec();
                if !ready.is_empty() {
                    self.parser.process(ready);
                    changed = true;
                }
                self.sync_carry = carry;
            }
        }
        if finished && !self.sync_carry.is_empty() {
            // A child that exits inside a frame never sends the terminator;
            // render what it wrote instead of dropping it.
            let carry = std::mem::take(&mut self.sync_carry);
            self.parser.process(&carry);
            changed = true;
        }
        if let Some(exit) = exited {
            self.exit = Some(exit);
            changed = true;
        }
        Ok(changed)
    }

    pub fn enter_copy_mode(&mut self) {
        let (row, col) = self.parser.screen().cursor_position();
        self.copy = Some(CopyCursor {
            row: row.min(self.rows.saturating_sub(1)),
            col: col.min(self.cols.saturating_sub(1)),
            anchor: None,
        });
    }

    pub fn leave_copy_mode(&mut self) {
        self.copy = None;
        self.search = None;
    }

    pub fn copy_mode(&self) -> Option<&CopyCursor> {
        self.copy.as_ref()
    }

    pub fn start_search(&mut self) {
        self.search = Some(SearchState {
            query: String::new(),
            typing: true,
            case_sensitive: false,
            regex: false,
            error: None,
            missed: false,
        });
    }

    /// The query while the user is typing it.
    pub fn search_input(&self) -> Option<&str> {
        self.search
            .as_ref()
            .filter(|state| state.typing)
            .map(|state| state.query.as_str())
    }

    /// The retained query, whether or not the user is typing.
    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(|state| state.query.as_str())
    }

    pub fn search_push(&mut self, character: char) {
        if let Some(state) = self.search.as_mut() {
            if state.typing {
                state.query.push(character);
                state.error = None;
                state.missed = false;
            }
        }
    }

    pub fn search_backspace(&mut self) {
        if let Some(state) = self.search.as_mut() {
            if state.typing {
                state.query.pop();
                state.error = None;
                state.missed = false;
            }
        }
    }

    /// Whether the retained query matches case exactly. The default is
    /// insensitive, like a pager search.
    pub fn search_case_sensitive(&self) -> bool {
        self.search
            .as_ref()
            .is_some_and(|state| state.case_sensitive)
    }

    /// Whether the retained query is a regular expression.
    pub fn search_regex(&self) -> bool {
        self.search.as_ref().is_some_and(|state| state.regex)
    }

    /// The compile error from the last find, so the caller can say why a
    /// pattern found nothing.
    pub fn search_error(&self) -> Option<&str> {
        self.search
            .as_ref()
            .and_then(|state| state.error.as_deref())
    }

    /// Whether the last find ran and matched nothing.
    pub fn search_missed(&self) -> bool {
        self.search.as_ref().is_some_and(|state| state.missed)
    }

    pub fn toggle_search_case(&mut self) {
        if let Some(state) = self.search.as_mut() {
            state.case_sensitive = !state.case_sensitive;
            state.error = None;
            state.missed = false;
        }
    }

    pub fn toggle_search_regex(&mut self) {
        if let Some(state) = self.search.as_mut() {
            state.regex = !state.regex;
            state.error = None;
            state.missed = false;
        }
    }

    pub fn clear_search(&mut self) {
        self.search = None;
    }

    /// Searches older than the current view and moves the view and cursor to
    /// the first match. The query is case-insensitive by default and can be
    /// read as a regular expression. Returns false when nothing matched or the
    /// expression did not compile; `search_error` names the compile failure.
    pub fn find_next(&mut self) -> bool {
        let Some((query, case_sensitive, regex)) = self
            .search
            .as_ref()
            .map(|state| (state.query.clone(), state.case_sensitive, state.regex))
            .filter(|(query, _, _)| !query.is_empty())
        else {
            return false;
        };
        let matcher = if regex {
            match regex::RegexBuilder::new(&query)
                .case_insensitive(!case_sensitive)
                .build()
            {
                Ok(matcher) => Some(matcher),
                Err(error) => {
                    if let Some(state) = self.search.as_mut() {
                        let first = error.to_string();
                        let first = first.lines().next().unwrap_or("bad pattern");
                        state.error = Some(first.chars().take(80).collect());
                        state.missed = false;
                    }
                    return false;
                }
            }
        } else {
            None
        };
        if let Some(state) = self.search.as_mut() {
            state.error = None;
            state.missed = false;
        }
        let start = self.scroll.saturating_add(1);
        let last = self.parser.screen().scrollback_len();
        for offset in start..=last {
            self.parser.screen_mut().set_scrollback(offset);
            if let Some((row, col)) = self.find_in_view(&query, case_sensitive, matcher.as_ref()) {
                self.scroll = offset;
                if let Some(cursor) = self.copy.as_mut() {
                    cursor.row = row;
                    cursor.col = col;
                    cursor.anchor = None;
                }
                if let Some(state) = self.search.as_mut() {
                    state.typing = false;
                }
                return true;
            }
        }
        self.parser.screen_mut().set_scrollback(self.scroll);
        if let Some(state) = self.search.as_mut() {
            state.missed = true;
        }
        false
    }

    fn find_in_view(
        &self,
        needle: &str,
        case_sensitive: bool,
        matcher: Option<&regex::Regex>,
    ) -> Option<(u16, u16)> {
        let screen = self.parser.screen();
        for row in 0..self.rows {
            let mut text = String::new();
            let mut starts: Vec<u16> = Vec::new();
            for col in 0..self.cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                let contents = crate::sanitize::sanitize_terminal_text(cell.contents());
                if contents.is_empty() {
                    continue;
                }
                starts.push(col);
                text.push_str(contents.as_ref());
            }
            let character = if let Some(matcher) = matcher {
                matcher
                    .find(&text)
                    .map(|found| text[..found.start()].chars().count())
            } else if case_sensitive {
                text.find(needle).map(|byte| text[..byte].chars().count())
            } else {
                find_insensitive(&text, needle)
            };
            if let Some(character) = character {
                let col = starts.get(character).copied().unwrap_or(0);
                return Some((row, col));
            }
        }
        None
    }

    /// Moves the copy cursor inside the grid; deltas clamp at the edges.
    pub fn copy_move(&mut self, row_delta: i32, col_delta: i32) {
        let (rows, cols) = (self.rows, self.cols);
        if let Some(cursor) = self.copy.as_mut() {
            cursor.row = clamp_step(cursor.row, row_delta, rows);
            cursor.col = clamp_step(cursor.col, col_delta, cols);
        }
    }

    pub fn copy_toggle_anchor(&mut self) {
        if let Some(cursor) = self.copy.as_mut() {
            cursor.anchor = match cursor.anchor {
                Some(_) => None,
                None => Some((cursor.row, cursor.col)),
            };
        }
    }

    /// The selection in document order, or the cursor line when no anchor is
    /// set. Trailing spaces are trimmed per line.
    pub fn copy_selection(&self) -> String {
        let Some(cursor) = self.copy.as_ref() else {
            return String::new();
        };
        let text = match cursor.anchor {
            Some(anchor) => self.grid_text(anchor, (cursor.row, cursor.col)),
            None => self.grid_text((cursor.row, 0), (cursor.row, self.cols.saturating_sub(1))),
        };
        strip_selection_gutter(&text)
    }

    fn grid_text(&self, from: (u16, u16), to: (u16, u16)) -> String {
        let (start, end) = if from <= to { (from, to) } else { (to, from) };
        let screen = self.parser.screen();
        let mut result = String::new();
        for row in start.0..=end.0 {
            let first = if row == start.0 { start.1 } else { 0 };
            let last = if row == end.0 {
                end.1
            } else {
                self.cols.saturating_sub(1)
            };
            let mut line = String::new();
            for col in first..=last {
                if let Some(cell) = screen.cell(row, col) {
                    line.push_str(
                        crate::sanitize::sanitize_terminal_text(cell.contents()).as_ref(),
                    );
                }
            }
            result.push_str(line.trim_end());
            if row != end.0 {
                result.push('\n');
            }
        }
        result
    }

    /// Moves the view up to `lines` rows of history, clamped to what exists.
    pub fn scroll_up(&mut self, lines: usize) {
        let available = self.parser.screen().scrollback_len();
        self.scroll = self.scroll.saturating_add(lines).min(available);
        self.parser.screen_mut().set_scrollback(self.scroll);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll = self.scroll.saturating_sub(lines);
        self.parser.screen_mut().set_scrollback(self.scroll);
    }

    /// Returns to the live screen. Typing calls this first, so a keystroke
    /// never goes to a child whose output is off screen.
    pub fn scroll_to_live(&mut self) {
        if self.scroll != 0 {
            self.scroll = 0;
            self.parser.screen_mut().set_scrollback(0);
        }
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll
    }

    /// Returns whether the pane size changed, so the caller can redraw.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<bool> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return Ok(false);
        }
        let cell_pixels = host_cell_pixels();
        self.session
            .resize(cols, rows, pane_pixels(cols, rows, cell_pixels))?;
        let (Some(rows), Some(cols)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) else {
            return Ok(true);
        };
        self.parser.screen_mut().set_size(rows, cols);
        self.rows = rows.get();
        self.cols = cols.get();
        let available = self.parser.screen().scrollback_len();
        self.scroll = self.scroll.min(available);
        self.parser.screen_mut().set_scrollback(self.scroll);
        Ok(true)
    }

    /// Writes one keystroke. Returns `false` when the key has no terminal
    /// encoding or the child already exited, so the caller can ignore it.
    pub fn write_key(&mut self, key: KeyEvent) -> Result<bool> {
        if self.exit.is_some() {
            return Ok(false);
        }
        self.scroll_to_live();
        let Some(bytes) = encode_key(key) else {
            return Ok(false);
        };
        self.session.write(&bytes)?;
        Ok(true)
    }

    /// Writes pasted text with CRLF and bare CR normalized to LF. Returns
    /// `false` once the child exited.
    pub fn write_text(&mut self, text: &str) -> Result<bool> {
        if self.exit.is_some() {
            return Ok(false);
        }
        self.scroll_to_live();
        let normalized = if text.contains('\r') {
            Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            Cow::Borrowed(text)
        };
        self.session.write(normalized.as_bytes())?;
        Ok(true)
    }

    pub fn render(&self) -> Vec<Line<'static>> {
        let screen = self.parser.screen();
        let mut lines = Vec::with_capacity(self.rows as usize);
        for row in 0..self.rows {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut text = String::new();
            let mut style = Style::default();
            for col in 0..self.cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                let contents = crate::sanitize::sanitize_terminal_text(cell.contents());
                if contents.is_empty() {
                    continue;
                }
                let mut cell_style = cell_style(cell);
                if let Some(cursor) = self.copy.as_ref() {
                    let position = (row, col);
                    let highlighted = position == (cursor.row, cursor.col)
                        || cursor.anchor.is_some_and(|anchor| {
                            let start = anchor.min((cursor.row, cursor.col));
                            let end = anchor.max((cursor.row, cursor.col));
                            position >= start && position <= end
                        });
                    if highlighted {
                        cell_style = cell_style.add_modifier(Modifier::REVERSED);
                    }
                }
                if cell_style != style && !text.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut text), style));
                }
                style = cell_style;
                text.push_str(contents.as_ref());
            }
            if !text.is_empty() {
                spans.push(Span::styled(text, style));
            }
            lines.push(Line::from(spans));
        }
        lines
    }

    /// The visible grid as plain text with trailing blank rows removed, so a
    /// user can carry terminal output into the next prompt.
    pub fn capture_visible(&self) -> String {
        let mut lines = self.visible_plain_lines();
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }

    /// The newest history and visible screen as plain text, bounded by lines
    /// and bytes. The viewport returns to where it was before the capture.
    pub fn capture_scrollback(&mut self, max_lines: usize, max_bytes: usize) -> String {
        let max_lines = max_lines.max(1);
        let max_bytes = max_bytes.max(1);
        let saved = self.scroll;
        let history_len = self.parser.screen().scrollback_len();
        let rows = self.rows as usize;

        self.parser.screen_mut().set_scrollback(0);
        let screen = self.visible_plain_lines();

        let full_chunks = history_len / rows;
        let mut history_chunks: Vec<Vec<String>> = Vec::with_capacity(full_chunks + 1);
        for step in 1..=full_chunks {
            self.parser
                .screen_mut()
                .set_scrollback((step * rows).min(history_len));
            history_chunks.push(self.visible_plain_lines());
        }

        let remainder = history_len % rows;
        let top = if remainder > 0 {
            self.parser.screen_mut().set_scrollback(history_len);
            let mut lines = self.visible_plain_lines();
            lines.truncate(remainder);
            lines
        } else {
            Vec::new()
        };
        self.parser.screen_mut().set_scrollback(saved);

        let mut lines = top;
        for chunk in history_chunks.into_iter().rev() {
            lines.extend(chunk);
        }
        lines.extend(screen);
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        if lines.len() > max_lines {
            lines.drain(..lines.len() - max_lines);
        }
        let mut text = lines.join("\n");
        if text.len() > max_bytes {
            let mut start = text.len() - max_bytes;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            let tail = &text[start..];
            let tail = tail.split_once('\n').map_or(tail, |(_, rest)| rest);
            text = tail.trim_start_matches('\n').to_string();
        }
        text
    }

    fn visible_plain_lines(&self) -> Vec<String> {
        let screen = self.parser.screen();
        let mut lines = Vec::with_capacity(self.rows as usize);
        for row in 0..self.rows {
            let mut text = String::new();
            for col in 0..self.cols {
                if let Some(cell) = screen.cell(row, col) {
                    text.push_str(
                        crate::sanitize::sanitize_terminal_text(cell.contents()).as_ref(),
                    );
                }
            }
            lines.push(text.trim_end().to_string());
        }
        lines
    }

    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    pub fn exit(&self) -> Option<&PtyExit> {
        self.exit.as_ref()
    }

    pub fn lost_output(&self) -> bool {
        self.lost_output
    }

    pub fn kill(&mut self) {
        let _ = self.session.kill();
    }
}

fn clamp_step(value: u16, delta: i32, limit: u16) -> u16 {
    let moved = i32::from(value) + delta;
    moved.clamp(0, i32::from(limit.saturating_sub(1))) as u16
}

fn nonzero(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value.max(1)).expect("clamped to at least one")
}

fn cell_style(cell: &vt100::Cell) -> Style {
    let mut style = Style::default()
        .fg(terminal_color(cell.fgcolor()))
        .bg(terminal_color(cell.bgcolor()));
    if cell.bold() {
        style = style.add_modifier(Modifier::BOLD);
    }
    if cell.underline() {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if cell.inverse() {
        style = style.add_modifier(Modifier::REVERSED);
    }
    style
}

fn terminal_color(color: vt100::Color) -> Color {
    match color {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(index) => Color::Indexed(index),
        vt100::Color::Rgb(red, green, blue) => Color::Rgb(red, green, blue),
    }
}

/// Encodes a key press as the bytes a terminal would send. `None` means the key
/// has no terminal meaning for this pane.
pub fn encode_key(key: KeyEvent) -> Option<Vec<u8>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let mut bytes = match key.code {
        KeyCode::Char(character) if ctrl => {
            let lower = character.to_ascii_lowercase();
            if lower.is_ascii_lowercase() {
                vec![(lower as u8) - b'a' + 1]
            } else if character == ' ' {
                vec![0]
            } else {
                return None;
            }
        }
        KeyCode::Char(character) => {
            let mut buffer = [0u8; 4];
            character.encode_utf8(&mut buffer).as_bytes().to_vec()
        }
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::F(number) => function_key(number)?,
        _ => return None,
    };
    if alt && matches!(key.code, KeyCode::Char(_)) {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

fn function_key(number: u8) -> Option<Vec<u8>> {
    let sequence: &[u8] = match number {
        1 => b"\x1bOP",
        2 => b"\x1bOQ",
        3 => b"\x1bOR",
        4 => b"\x1bOS",
        5 => b"\x1b[15~",
        6 => b"\x1b[17~",
        7 => b"\x1b[18~",
        8 => b"\x1b[19~",
        9 => b"\x1b[20~",
        10 => b"\x1b[21~",
        11 => b"\x1b[23~",
        12 => b"\x1b[24~",
        _ => return None,
    };
    Some(sequence.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn modified(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn sh(script: &str) -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec!["-c".to_string(), script.to_string()],
        )
    }

    fn pump_until_exit(pane: &mut TerminalPane) -> PtyExit {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            pane.pump().unwrap();
            if let Some(exit) = pane.exit() {
                return exit.clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the pane never saw an exit");
    }

    /// Keeps reading the pty until the screen satisfies the probe. The child
    /// can exit before the last read returns, so one pump after an exit is not
    /// enough on a slow host.
    fn pump_until(pane: &mut TerminalPane, mut done: impl FnMut(&TerminalPane) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            pane.pump().unwrap();
            if done(pane) || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn rendered_text(pane: &TerminalPane) -> String {
        pane.render()
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn keys_encode_as_terminal_bytes() {
        assert_eq!(encode_key(key(KeyCode::Char('a'))), Some(b"a".to_vec()));
        assert_eq!(
            encode_key(modified(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(vec![3])
        );
        assert_eq!(
            encode_key(modified(KeyCode::Char('x'), KeyModifiers::ALT)),
            Some(b"\x1bx".to_vec())
        );
        assert_eq!(encode_key(key(KeyCode::Enter)), Some(b"\r".to_vec()));
        assert_eq!(encode_key(key(KeyCode::Backspace)), Some(vec![0x7f]));
        assert_eq!(encode_key(key(KeyCode::Up)), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode_key(key(KeyCode::F(5))), Some(b"\x1b[15~".to_vec()));
        assert_eq!(encode_key(key(KeyCode::Null)), None);
        assert_eq!(encode_key(key(KeyCode::F(13))), None);
    }

    #[test]
    fn a_screen_reset_clears_earlier_output() {
        let (program, args) = sh("printf before-reset; printf '\\033c'; printf after-reset");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 60, 10).unwrap();

        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| {
            rendered_text(pane).contains("after-reset")
        });

        assert!(exit.success(), "{exit:?}");
        let text = rendered_text(&pane);
        assert!(text.contains("after-reset"), "{text}");
        assert!(!text.contains("before-reset"), "{text}");
    }

    #[test]
    fn pasted_crlf_arrives_as_lf_in_the_child() {
        let (program, args) = sh("stty raw -echo; printf READY; head -c 4 | od -An -t x1");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 60, 10).unwrap();
        pump_until(&mut pane, |pane| rendered_text(pane).contains("READY"));
        pane.write_text("a\r\nb\r\n").unwrap();
        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("61"));
        assert!(exit.success(), "{exit:?}");
        let text = rendered_text(&pane);
        let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(compact.contains("61 0a 62 0a"), "{text}");
        assert!(!compact.contains("0d"), "{text}");
    }

    #[test]
    fn a_pane_renders_command_output() {
        let (program, args) = sh("printf hello-pane");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 60, 10).unwrap();

        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("hello-pane"));

        assert!(exit.success(), "{exit:?}");
        let text = rendered_text(&pane);
        assert!(text.contains("hello-pane"), "{text}");
    }

    #[test]
    fn a_restarted_pane_keeps_its_command_and_changes_directory() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let old_path = old.path().canonicalize().unwrap();
        let new_path = new.path().canonicalize().unwrap();
        let (program, args) = sh("pwd; sleep 2");
        let mut pane = TerminalPane::open(&program, &args, &old_path, 80, 10).unwrap();
        pump_until(&mut pane, |pane| {
            rendered_text(pane).contains(&old_path.to_string_lossy().to_string())
        });
        assert_eq!(pane.cwd(), old_path.as_path());

        let mut restarted = pane.restart_at(&new_path).unwrap();
        assert_eq!(restarted.cwd(), new_path.as_path());
        pump_until(&mut restarted, |pane| {
            rendered_text(pane).contains(&new_path.to_string_lossy().to_string())
        });
        let text = rendered_text(&restarted);
        assert!(
            text.contains(&new_path.to_string_lossy().to_string()),
            "{text}"
        );
    }

    #[test]
    fn a_pane_reports_output_then_no_change_after_exit() {
        let (program, args) = sh("printf output-change");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 60, 10).unwrap();
        let exit = pump_until_exit(&mut pane);
        assert!(exit.success(), "{exit:?}");
        pump_until(&mut pane, |pane| {
            rendered_text(pane).contains("output-change")
        });
        assert!(!pane.pump().unwrap(), "a quiet finished pane changed");
    }

    #[test]
    fn a_cleared_lost_output_requests_one_redraw() {
        let mut pane = TerminalPane::open("/bin/cat", &[], Path::new("/tmp"), 60, 10).unwrap();
        pane.lost_output = true;

        assert!(pane.pump().unwrap(), "clearing the warning did not redraw");
        assert!(!pane.lost_output(), "the warning flag stayed set");
        assert!(!pane.pump().unwrap(), "a quiet pane changed again");
        pane.kill();
    }

    #[test]
    fn a_pane_never_emits_bidi_or_invisible_controls() {
        let (program, args) = sh("printf 'left\u{202e}right\u{200b}end\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 60, 10).unwrap();
        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("left"));
        assert!(exit.success(), "{exit:?}");

        let rendered = rendered_text(&pane);
        assert!(
            !rendered.contains('\u{202e}'),
            "a bidi override reached the pane"
        );
        assert!(
            !rendered.contains('\u{200b}'),
            "an invisible space reached the pane"
        );
        assert!(rendered.contains('\u{fffd}'), "{rendered}");
        assert!(
            rendered.contains("left") && rendered.contains("right"),
            "{rendered}"
        );

        let captured = pane.capture_visible();
        assert!(!captured.contains('\u{202e}'), "{captured:?}");
        assert!(!captured.contains('\u{200b}'), "{captured:?}");
    }

    #[test]
    fn a_pane_accepts_keys_while_running_and_refuses_them_after_exit() {
        let mut pane = TerminalPane::open("/bin/cat", &[], Path::new("/tmp"), 60, 10).unwrap();
        assert!(pane.write_key(key(KeyCode::Char('x'))).unwrap());

        pane.kill();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && pane.exit().is_none() {
            pane.pump().unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(pane.exit().is_some(), "the killed child never exited");
        assert!(!pane.write_key(key(KeyCode::Char('y'))).unwrap());
    }

    #[test]
    fn pane_pixels_scale_the_host_cell_to_the_pane() {
        assert_eq!(pane_pixels(120, 38, (10, 20)), (1200, 760));
        assert_eq!(pane_pixels(80, 24, (0, 0)), (0, 0));
        assert_eq!(
            pane_pixels(u16::MAX, u16::MAX, (u16::MAX, u16::MAX)),
            (u16::MAX, u16::MAX)
        );
    }

    #[test]
    fn a_pane_resize_updates_both_sides() {
        let mut pane = TerminalPane::open("/bin/cat", &[], Path::new("/tmp"), 60, 10).unwrap();
        assert!(pane.resize(100, 30).unwrap());
        assert!(!pane.resize(100, 30).unwrap());

        assert_eq!(pane.size(), (100, 30));
        assert_eq!(pane.render().len(), 30);
        pane.kill();
    }

    #[test]
    fn a_pane_scrolls_back_through_history_and_returns_to_live() {
        let (program, args) = sh("i=1; while [ $i -le 200 ]; do echo line-$i; i=$((i+1)); done");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();

        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("line-200"));
        assert!(exit.success(), "{exit:?}");
        let live = rendered_text(&pane);
        assert!(live.contains("line-200"), "{live}");

        pane.scroll_up(40);
        assert!(pane.scroll_offset() > 0);
        let scrolled = rendered_text(&pane);
        assert_ne!(scrolled, live, "the view did not move");
        assert!(!scrolled.contains("line-200"), "{scrolled}");

        pane.scroll_to_live();
        assert_eq!(pane.scroll_offset(), 0);
        assert!(rendered_text(&pane).contains("line-200"));
    }

    #[test]
    fn scrolling_is_clamped_to_available_history() {
        let (program, args) = sh("i=1; while [ $i -le 200 ]; do echo line-$i; i=$((i+1)); done");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("line-200"));

        pane.scroll_up(100_000);
        let clamped = pane.scroll_offset();
        assert!(clamped > 0, "no history was reachable");
        assert!(
            clamped <= TERMINAL_SCROLLBACK_LINES,
            "scroll offset {clamped} exceeded the configured history"
        );
        pane.scroll_up(10_000);
        assert_eq!(pane.scroll_offset(), clamped, "the clamp moved");

        pane.scroll_down(100_000);
        assert_eq!(pane.scroll_offset(), 0);
    }

    #[test]
    fn typing_returns_to_the_live_view_before_writing() {
        let (program, args) =
            sh("i=1; while [ $i -le 100 ]; do echo row-$i; i=$((i+1)); done; cat");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !rendered_text(&pane).contains("row-100") {
            pane.pump().unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rendered_text(&pane).contains("row-100"));

        pane.scroll_up(20);
        assert!(pane.scroll_offset() > 0);
        assert!(pane.write_key(key(KeyCode::Char('x'))).unwrap());
        assert_eq!(
            pane.scroll_offset(),
            0,
            "typing must return the view to the live screen"
        );
        pane.kill();
    }

    #[test]
    fn a_scrollback_snapshot_keeps_the_newest_bounded_lines() {
        let (program, args) = sh("i=1; while [ $i -le 200 ]; do echo line-$i; i=$((i+1)); done");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();
        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("line-200"));
        assert!(exit.success(), "{exit:?}");

        let snapshot = pane.capture_scrollback(50, 16 * 1024);
        let lines = snapshot.lines().collect::<Vec<_>>();
        assert!(lines.len() <= 50, "snapshot kept {} lines", lines.len());
        assert!(snapshot.contains("line-200"), "{snapshot}");
        assert!(snapshot.contains("line-151"), "{snapshot}");
        assert!(!snapshot.contains("line-1\n"), "{snapshot}");
        assert_eq!(pane.scroll_offset(), 0, "capture moved the live view");
    }

    #[test]
    fn a_scrollback_snapshot_is_bounded_by_bytes() {
        let (program, args) = sh("i=1; while [ $i -le 40 ]; do echo line-$i; i=$((i+1)); done");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();
        let exit = pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("line-40"));
        assert!(exit.success(), "{exit:?}");

        let snapshot = pane.capture_scrollback(200, 64);
        assert!(
            snapshot.len() <= 64,
            "snapshot was {} bytes",
            snapshot.len()
        );
        assert!(snapshot.contains("line-40"), "{snapshot}");
    }

    #[test]
    fn restored_history_sits_above_the_live_screen() {
        let history = (1..=40)
            .map(|index| format!("restored-{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut pane = TerminalPane::open_with_env_and_history(
            "/bin/cat",
            &[],
            Path::new("/tmp"),
            &[],
            &history,
            40,
            8,
        )
        .unwrap();

        let live = rendered_text(&pane);
        assert!(live.contains("restored-40"), "{live}");
        assert!(!live.contains("restored-1 "), "{live}");
        pane.scroll_up(100);
        let top = rendered_text(&pane);
        assert!(top.contains("restored-1"), "{top}");
        pane.scroll_to_live();
        assert!(rendered_text(&pane).contains("restored-40"));
        pane.kill();
    }

    #[test]
    fn restored_history_is_sanitized_before_parsing() {
        let mut pane = TerminalPane::open_with_env_and_history(
            "/bin/cat",
            &[],
            Path::new("/tmp"),
            &[],
            "\u{1b}[31mred\r\u{202e}left",
            40,
            8,
        )
        .unwrap();
        let captured = pane.capture_visible();
        assert!(!captured.contains('\u{1b}'), "{captured:?}");
        assert!(!captured.contains('\u{202e}'), "{captured:?}");
        assert!(captured.contains("red"), "{captured:?}");
        assert!(captured.contains("left"), "{captured:?}");
        pane.kill();
    }

    #[test]
    fn capture_visible_returns_the_screen_without_trailing_blank_rows() {
        let (program, args) = sh("printf 'first\nsecond\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| {
            pane.capture_visible().starts_with("first\nsecond")
        });

        let captured = pane.capture_visible();
        assert!(captured.starts_with("first\nsecond"), "{captured:?}");
        assert!(!captured.ends_with('\n'), "{captured:?}");
        assert!(
            !captured.lines().last().unwrap_or_default().is_empty(),
            "trailing blank rows were kept: {captured:?}"
        );
    }

    #[test]
    fn capture_visible_is_empty_before_the_child_writes() {
        let pane = TerminalPane::open("/bin/cat", &[], Path::new("/tmp"), 40, 8).unwrap();
        assert_eq!(pane.capture_visible(), "");
    }

    #[test]
    fn copy_mode_starts_inside_the_grid_and_clamps_movement() {
        let (program, args) = sh("printf 'alpha\nbeta\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pane.pump().unwrap();

        pane.enter_copy_mode();
        let start = pane.copy_mode().cloned().expect("copy mode");
        assert!(start.row < 8 && start.col < 20, "{start:?}");

        pane.copy_move(-100, -100);
        let corner = pane.copy_mode().cloned().expect("copy mode");
        assert_eq!((corner.row, corner.col), (0, 0));
        pane.copy_move(-1, -1);
        let corner = pane.copy_mode().cloned().expect("copy mode");
        assert_eq!((corner.row, corner.col), (0, 0));

        pane.copy_move(100, 100);
        let corner = pane.copy_mode().cloned().expect("copy mode");
        assert_eq!((corner.row, corner.col), (7, 19));
    }

    #[test]
    fn copy_selection_reads_in_document_order() {
        let (program, args) = sh("printf 'alpha\nbeta\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("beta"));

        pane.enter_copy_mode();
        pane.copy_move(-100, -100);
        pane.copy_toggle_anchor();
        pane.copy_move(1, 3);
        assert_eq!(pane.copy_selection(), "alpha\nbeta");

        pane.copy_toggle_anchor();
        pane.copy_toggle_anchor();
        pane.copy_move(-1, -3);
        assert_eq!(
            pane.copy_selection(),
            "alpha\nbeta",
            "a selection anchored below the cursor must read the same"
        );
    }

    #[test]
    fn copy_selection_without_an_anchor_takes_the_line() {
        let (program, args) = sh("printf 'alpha\nbeta\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("beta"));

        pane.enter_copy_mode();
        pane.copy_move(-100, -100);
        pane.copy_move(1, 0);
        assert_eq!(pane.copy_selection(), "beta");
    }

    #[test]
    fn copy_selection_strips_a_shared_gutter() {
        let (program, args) = sh("printf '    alpha\n    beta\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("beta"));

        pane.enter_copy_mode();
        pane.copy_move(-100, -100);
        pane.copy_toggle_anchor();
        pane.copy_move(1, 100);
        assert_eq!(pane.copy_selection(), "alpha\nbeta");
    }

    #[test]
    fn copy_selection_keeps_relative_indentation() {
        let (program, args) = sh("printf '    alpha\n      beta\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("beta"));

        pane.enter_copy_mode();
        pane.copy_move(-100, -100);
        pane.copy_toggle_anchor();
        pane.copy_move(1, 100);
        assert_eq!(pane.copy_selection(), "alpha\n  beta");
    }

    #[test]
    fn copy_selection_ignores_blank_lines_when_finding_the_gutter() {
        let (program, args) = sh("printf '    alpha\n\n    beta\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("beta"));

        pane.enter_copy_mode();
        pane.copy_move(-100, -100);
        pane.copy_toggle_anchor();
        pane.copy_move(2, 100);
        assert_eq!(pane.copy_selection(), "alpha\n\nbeta");
    }

    #[test]
    fn a_single_line_copy_trims_its_leading_gutter() {
        let (program, args) = sh("printf '    alpha\n'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("alpha"));

        pane.enter_copy_mode();
        pane.copy_move(-100, -100);
        assert_eq!(pane.copy_selection(), "alpha");
    }

    fn paged_pane() -> TerminalPane {
        let (program, args) = sh("i=1; while [ $i -le 200 ]; do echo line-$i; i=$((i+1)); done");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 40, 8).unwrap();
        pump_until_exit(&mut pane);
        // The child can exit while output is still buffered. Drain to the last
        // line before searching, or a loaded runner can search a partial pty.
        pump_until(&mut pane, |pane| rendered_text(pane).contains("line-200"));
        assert!(
            rendered_text(&pane).contains("line-200"),
            "the pty output did not drain to the last line"
        );
        pane
    }

    #[test]
    fn search_moves_the_view_to_an_older_match() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        for character in "line-30".chars() {
            pane.search_push(character);
        }

        assert!(pane.find_next(), "the history contains line-30");
        assert!(
            pane.scroll_offset() > 0,
            "the view did not move into history"
        );
        assert_eq!(pane.search_input(), None, "typing did not end");
        assert_eq!(pane.search_query(), Some("line-30"));
        assert!(
            rendered_text(&pane).contains("line-30"),
            "{:?}",
            rendered_text(&pane)
        );
        let cursor = pane.copy_mode().cloned().expect("copy mode");
        assert_eq!(cursor.col, 0, "the cursor did not land on the match start");
    }

    #[test]
    fn search_without_a_match_keeps_the_view() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        for character in "zzz-not-there".chars() {
            pane.search_push(character);
        }
        let before = pane.scroll_offset();

        assert!(!pane.find_next());
        assert_eq!(pane.scroll_offset(), before, "a miss moved the view");
        assert!(pane.search_input().is_some(), "typing ended on a miss");
        assert!(pane.search_missed(), "the miss is reported");
    }

    #[test]
    fn search_is_case_insensitive_by_default() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        for character in "LINE-30".chars() {
            pane.search_push(character);
        }

        assert!(pane.find_next(), "the default search is insensitive");
        assert!(!pane.search_missed());
        assert!(
            rendered_text(&pane).contains("line-30"),
            "{:?}",
            rendered_text(&pane)
        );
    }

    #[test]
    fn search_case_toggle_makes_the_query_exact() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        for character in "LINE-30".chars() {
            pane.search_push(character);
        }
        pane.toggle_search_case();

        assert!(pane.search_case_sensitive());
        assert!(!pane.find_next(), "an exact search rejects the case");
        assert!(pane.search_input().is_some(), "typing ended on a miss");
        assert!(pane.search_missed());
    }

    #[test]
    fn search_regex_matches_a_pattern_and_reports_a_bad_one() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        pane.toggle_search_regex();
        for character in "line-3[0-9]".chars() {
            pane.search_push(character);
        }

        assert!(pane.search_regex());
        assert!(
            pane.find_next(),
            "the pattern matches line-30 through line-39"
        );
        assert!(pane.search_error().is_none());
        assert!(
            rendered_text(&pane).contains("line-3"),
            "{:?}",
            rendered_text(&pane)
        );

        pane.start_search();
        pane.toggle_search_regex();
        pane.search_push('(');
        assert!(!pane.find_next(), "an unbalanced group cannot match");
        assert!(
            pane.search_error()
                .is_some_and(|error| error.contains("regex")),
            "{:?}",
            pane.search_error()
        );
        assert!(
            pane.search_input().is_some(),
            "typing ended on a bad pattern"
        );
    }

    #[test]
    fn a_folded_match_maps_back_to_the_original_character() {
        assert_eq!(find_insensitive("😀 Alpha", "alpha"), Some(2));
        assert_eq!(find_insensitive("Äpfel", "äpfel"), Some(0));
        assert_eq!(find_insensitive("abc", "zzz"), None);
        assert_eq!(find_insensitive("abc", ""), None);
    }

    #[test]
    fn a_complete_synchronized_frame_is_not_held() {
        let bytes = b"\x1b[?2026hhello\x1b[?2026l";
        let (ready, carry) = split_synchronized_output(bytes);
        assert_eq!(ready, bytes.as_slice());
        assert!(carry.is_empty(), "a closed frame stays in one read");
    }

    #[test]
    fn an_open_synchronized_frame_is_held_from_its_begin() {
        let bytes = b"before\x1b[?2026hhalf";
        let (ready, carry) = split_synchronized_output(bytes);
        assert_eq!(ready, b"before" as &[u8]);
        assert_eq!(carry, b"\x1b[?2026hhalf" as &[u8]);
    }

    #[test]
    fn a_split_begin_marker_is_held_as_a_suffix() {
        let bytes = b"done\x1b[?20";
        let (ready, carry) = split_synchronized_output(bytes);
        assert_eq!(ready, b"done" as &[u8]);
        assert_eq!(carry, b"\x1b[?20" as &[u8]);
    }

    #[test]
    fn an_unterminated_frame_over_the_cap_is_processed() {
        let mut bytes = b"\x1b[?2026h".to_vec();
        bytes.resize(SYNC_BEGIN.len() + SYNC_CARRY_LIMIT, b'x');
        let (ready, carry) = split_synchronized_output(&bytes);
        assert_eq!(ready.len(), bytes.len());
        assert!(
            carry.is_empty(),
            "an oversized frame must not grow the pane"
        );
    }

    #[test]
    fn a_split_synchronized_frame_renders_only_after_its_terminator() {
        let (program, args) =
            sh("printf '\\033[?2026hHELLO\\n'; sleep 1; printf 'WORLD\\n\\033[?2026l'");
        let mut pane = TerminalPane::open(&program, &args, Path::new("/tmp"), 20, 8).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && pane.sync_carry.is_empty() {
            pane.pump().unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!pane.sync_carry.is_empty(), "the open frame was not held");
        assert!(
            !rendered_text(&pane).contains("HELLO"),
            "a split frame rendered before its terminator"
        );
        pump_until_exit(&mut pane);
        pump_until(&mut pane, |pane| rendered_text(pane).contains("WORLD"));
        let text = rendered_text(&pane);
        assert!(text.contains("HELLO"), "{text}");
        assert!(text.contains("WORLD"), "{text}");
    }

    #[test]
    fn search_input_pushes_and_pops_characters() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        pane.search_push('a');
        pane.search_push('b');
        assert_eq!(pane.search_input(), Some("ab"));
        pane.search_backspace();
        assert_eq!(pane.search_input(), Some("a"));
    }

    #[test]
    fn leaving_copy_mode_clears_the_search() {
        let mut pane = paged_pane();
        pane.enter_copy_mode();
        pane.start_search();
        pane.search_push('x');

        pane.leave_copy_mode();

        assert_eq!(pane.search_query(), None);
    }
}
