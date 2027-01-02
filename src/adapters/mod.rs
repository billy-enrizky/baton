use anyhow::Result;
use async_trait::async_trait;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::oneshot;

use crate::types::{
    ApprovalChoice, ApprovalDecision, GoalStatus, NativeSessionRef, PermissionMode, PlanEntry,
    QuestionAnswer, QuestionPrompt, TurnUsage,
};

/// A provider reported that its saved native session no longer exists. The
/// engine clears the stored row so the next turn starts a fresh session, and
/// the failed turn names the provider and session instead of retrying forever.
#[derive(Debug)]
pub struct ProviderSessionMissing {
    pub provider: crate::types::ProviderKey,
    pub session: String,
}

impl std::fmt::Display for ProviderSessionMissing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} lost its saved conversation {}; the next message starts a fresh session",
            self.provider, self.session
        )
    }
}

impl std::error::Error for ProviderSessionMissing {}

/// Explicit lifecycle for one provider adapter. The engine can read this
/// without taking the adapter mutex, so a busy or stuck turn remains
/// observable instead of looking like a locked black box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterState {
    Unloaded,
    Starting,
    Ready,
    TurnRunning,
    Cancelling,
    Disposing,
    Disposed,
}

impl AdapterState {
    pub fn as_str(self) -> &'static str {
        match self {
            AdapterState::Unloaded => "unloaded",
            AdapterState::Starting => "starting",
            AdapterState::Ready => "ready",
            AdapterState::TurnRunning => "turn-running",
            AdapterState::Cancelling => "cancelling",
            AdapterState::Disposing => "disposing",
            AdapterState::Disposed => "disposed",
        }
    }
}

#[derive(Debug)]
struct AdapterLifecycleInner {
    state: AdapterState,
    thread_id: Option<String>,
}

/// A cheap, cloneable handle to one adapter's lifecycle. State and owner
/// change together under one lock, so a reader never sees a running state
/// with no thread or a ready state with a stale owner.
#[derive(Debug, Clone)]
pub struct AdapterLifecycle {
    inner: Arc<Mutex<AdapterLifecycleInner>>,
}

impl Default for AdapterLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl AdapterLifecycle {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(AdapterLifecycleInner {
                state: AdapterState::Unloaded,
                thread_id: None,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, AdapterLifecycleInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn state(&self) -> AdapterState {
        self.lock().state
    }

    pub fn thread_id(&self) -> Option<String> {
        self.lock().thread_id.clone()
    }

    /// One consistent read for callers that render both fields together.
    pub fn snapshot(&self) -> (AdapterState, Option<String>) {
        let inner = self.lock();
        (inner.state, inner.thread_id.clone())
    }

    fn transition(&self, from: &[AdapterState], to: AdapterState, thread: Option<&str>) -> bool {
        let mut inner = self.lock();
        if !from.contains(&inner.state) {
            return false;
        }
        inner.state = to;
        inner.thread_id = thread.map(str::to_string);
        true
    }

    fn transition_keep_thread(&self, from: AdapterState, to: AdapterState) -> bool {
        let mut inner = self.lock();
        if inner.state != from {
            return false;
        }
        inner.state = to;
        true
    }

    pub fn starting(&self, thread_id: &str) {
        self.transition(
            &[AdapterState::Unloaded, AdapterState::Ready],
            AdapterState::Starting,
            Some(thread_id),
        );
    }

    pub fn turn_running(&self, thread_id: &str) {
        self.transition(
            &[
                AdapterState::Unloaded,
                AdapterState::Starting,
                AdapterState::Ready,
            ],
            AdapterState::TurnRunning,
            Some(thread_id),
        );
    }

    pub fn ready(&self) {
        self.transition(
            &[
                AdapterState::Starting,
                AdapterState::TurnRunning,
                AdapterState::Cancelling,
            ],
            AdapterState::Ready,
            None,
        );
    }

    pub fn cancelling(&self) {
        self.transition_keep_thread(AdapterState::TurnRunning, AdapterState::Cancelling);
    }

    pub fn disposing(&self) {
        self.transition(
            &[
                AdapterState::Unloaded,
                AdapterState::Starting,
                AdapterState::Ready,
                AdapterState::TurnRunning,
                AdapterState::Cancelling,
            ],
            AdapterState::Disposing,
            None,
        );
    }

    pub fn disposed(&self) {
        self.transition(&[AdapterState::Disposing], AdapterState::Disposed, None);
    }

    pub fn describe(&self) -> String {
        let (state, thread) = self.snapshot();
        let state = state.as_str();
        match thread {
            Some(thread) if !thread.is_empty() => {
                format!("{state}({})", thread.chars().take(8).collect::<String>())
            }
            _ => state.to_string(),
        }
    }
}

pub(crate) struct AdapterTurnGuard {
    lifecycle: AdapterLifecycle,
}

impl AdapterTurnGuard {
    pub(crate) fn new(lifecycle: AdapterLifecycle) -> Self {
        Self { lifecycle }
    }
}

impl Drop for AdapterTurnGuard {
    fn drop(&mut self) {
        self.lifecycle.ready();
    }
}

/// Bootstrap input for a harness runtime that can start before the first
/// turn. The cwd lets an ACP harness open the session its first prompt needs.
#[derive(Debug, Clone)]
pub struct WarmInput {
    pub cwd: String,
    pub auth_env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct TurnStartInput {
    pub thread_id: String,
    /// Baton turn number. Steering is scoped to this value.
    pub turn: i64,
    pub cwd: String,
    pub model: String,
    pub effort: Option<String>,
    pub prompt: String,
    pub permission_mode: PermissionMode,
    pub auth_env: Vec<(String, String)>,
    /// Ask the harness for a predicted next prompt after this turn. Off
    /// unless the home config sets `promptSuggestions`.
    pub prompt_suggestions: bool,
}

#[derive(Debug, Clone)]
pub struct RevertSessionInput {
    pub session: NativeSessionRef,
    pub before_turn_id: String,
    pub auth_env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct CompactSessionInput {
    pub thread_id: String,
    pub native_session_id: String,
    pub cwd: String,
    pub model: String,
    pub effort: Option<String>,
    pub permission_mode: PermissionMode,
    pub auth_env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct ForkSessionInput {
    pub cwd: String,
    pub model: String,
    pub session: NativeSessionRef,
    pub auth_env: Vec<(String, String)>,
    /// Provider turn id to fork through, inclusive. None forks the whole thread.
    pub last_turn_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ModelListInput {
    pub cwd: String,
    pub auth_env: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundTaskKind {
    Command,
    Monitor,
}

impl BackgroundTaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Monitor => "monitor",
        }
    }
}

/// How a background task finished. A zero exit removes the live row; a
/// nonzero exit or a signal keeps the row as a receipt under the thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundOutcome {
    Exited(i64),
    Signaled,
}

impl BackgroundOutcome {
    /// The one-line reason a finished row shows after its command.
    pub fn label(&self) -> String {
        match self {
            BackgroundOutcome::Exited(code) => format!("exit {code}"),
            BackgroundOutcome::Signaled => "signal".to_string(),
        }
    }
}

/// A command or monitor the harness is running outside the visible tool row.
/// `needs_user_action` is set only when the harness asks Baton to surface the
/// wait, such as a sign-in that only the person can finish. `outcome` is set
/// only after a failed exit, and a task with an outcome is no longer running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: BackgroundTaskKind,
    pub description: Option<String>,
    pub awaited: bool,
    pub needs_user_action: bool,
    pub outcome: Option<BackgroundOutcome>,
}

/// Tasks whose process is still running. A failed receipt is kept for the
/// transcript but must not hold a turn open or keep the machine awake.
pub fn running_background_tasks(tasks: &[BackgroundTask]) -> usize {
    tasks.iter().filter(|task| task.outcome.is_none()).count()
}

/// Appends the last painted output line to a tool's detail. The output runs
/// through a small terminal screen first, so carriage returns, erases, and
/// cursor moves apply before the line is sanitized and capped at 160
/// characters. A progress bar then shows its final frame instead of every
/// frame glued together.
pub fn detail_with_output(detail: &str, output: Option<&str>) -> String {
    let Some(line) = output.and_then(output_tail_text) else {
        return detail.to_string();
    };
    let cleaned = crate::sanitize::strip_terminal_sequences(&line);
    let sanitized = crate::sanitize::sanitize_terminal_text(&cleaned);
    let mut capped: String = sanitized.chars().take(160).collect();
    if sanitized.chars().count() > 160 {
        capped.push('…');
    }
    if detail.is_empty() {
        capped
    } else {
        format!("{detail} | {capped}")
    }
}

/// The last row a terminal would have painted for this output. Six rows keep
/// the newest lines after trailing newlines scroll the screen; tabs, wide
/// characters, carriage returns, erases, and the cursor moves vt100 applies
/// all land where the tool drew them.
fn output_tail_text(output: &str) -> Option<String> {
    const ROWS: u16 = 6;
    const COLUMNS: u16 = 200;
    let normalized = normalize_output_controls(output);
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(ROWS).expect("tail rows are nonzero"),
        std::num::NonZeroU16::new(COLUMNS).expect("tail columns are nonzero"),
        0,
    );
    parser.process(normalized.as_bytes());
    parser
        .screen()
        .rows(0, COLUMNS)
        .map(|row| row.trim().to_string())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .find(|row| !row.is_empty())
}

/// vt100 applies HPA, line erases, and insert or delete line but not HPR
/// (`CSI a`) or VPR (`CSI e`), which upstream command output does honor. It
/// also has no ESC D, ESC E, or C1 next line, so those become newlines. Both
/// rewrites are the equivalent move, and the plain path allocates nothing.
fn normalize_output_controls(output: &str) -> std::borrow::Cow<'_, str> {
    if !output.contains('\u{1b}') && !output.contains('\u{85}') {
        return output.into();
    }
    let mut out = String::with_capacity(output.len());
    let mut rest = output;
    while let Some(index) = rest.find(['\u{1b}', '\u{85}']) {
        out.push_str(&rest[..index]);
        let tail = &rest[index..];
        if let Some(after) = tail.strip_prefix('\u{85}') {
            out.push('\n');
            rest = after;
        } else if let Some(after) = tail
            .strip_prefix("\u{1b}E")
            .or_else(|| tail.strip_prefix("\u{1b}D"))
        {
            out.push('\n');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("\u{1b}[") {
            let params_len = after
                .find(|c: char| !c.is_ascii_digit() && c != ';')
                .unwrap_or(after.len());
            let (params, after_params) = after.split_at(params_len);
            let mut chars = after_params.chars();
            match chars.next() {
                Some('a') => {
                    out.push_str("\u{1b}[");
                    out.push_str(params);
                    out.push('C');
                    rest = chars.as_str();
                }
                Some('e') => {
                    out.push_str("\u{1b}[");
                    out.push_str(params);
                    out.push('B');
                    rest = chars.as_str();
                }
                _ => {
                    out.push_str("\u{1b}[");
                    rest = after;
                }
            }
        } else {
            out.push('\u{1b}');
            rest = &tail['\u{1b}'.len_utf8()..];
        }
    }
    out.push_str(rest);
    out.into()
}

/// A failed tool row includes its output tail so the row explains itself. A
/// passing tool keeps its detail and does not turn command output into chrome.
pub fn detail_with_failure(detail: &str, failed: bool, output: Option<&str>) -> String {
    if !failed {
        return detail.to_string();
    }
    detail_with_output(detail, output)
}

/// A shell command as a one-row label: skip leading setup lines, join line
/// continuations, and show the first line without a leading `cd` or
/// `NAME=value` setup chain. Text that is only setup keeps its original first
/// line, because those bytes are still what runs.
pub fn tidy_command(command: &str) -> String {
    let script = command.trim();
    let setup = without_leading_setup(script);
    let joined = join_line_continuations(if setup.is_empty() { script } else { setup });
    let first_line = joined.lines().next().unwrap_or_default().trim();
    let mut text = first_line;
    loop {
        let next = strip_leading_assignment(strip_leading_cd(text)).trim_start();
        if next == text {
            break;
        }
        text = next;
    }
    let tidied = text.trim();
    if tidied.is_empty() || tidy_no_command_word(tidied) {
        first_line.to_string()
    } else {
        tidied.to_string()
    }
}

fn is_horizontal_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn skip_whitespace(text: &str, start: usize) -> usize {
    start + (text.len() - start) - text[start..].trim_start().len()
}

fn skip_char_whitespace(text: &str, start: usize) -> usize {
    match text[start..]
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
    {
        Some((index, _)) => start + index,
        None => text.len(),
    }
}

fn join_line_continuations(script: &str) -> String {
    let bytes = script.as_bytes();
    let mut joined = String::with_capacity(script.len());
    let mut copied = 0;
    let mut index = 0;
    while index + 1 < bytes.len() {
        if is_horizontal_space(bytes[index]) && bytes[index + 1] == b'\\' {
            let mut cursor = index + 2;
            if bytes.get(cursor) == Some(&b'\r') {
                cursor += 1;
            }
            if bytes.get(cursor) == Some(&b'\n') {
                cursor += 1;
                while bytes
                    .get(cursor)
                    .is_some_and(|byte| is_horizontal_space(*byte))
                {
                    cursor += 1;
                }
                joined.push_str(&script[copied..index]);
                joined.push(' ');
                copied = cursor;
                index = cursor;
                continue;
            }
        }
        index += 1;
    }
    joined.push_str(&script[copied..]);
    joined
}

/// Drops leading comments, plain `set` lines, continuation-only lines, whole
/// plain assignment lines, and plain `cd` chains before the first command.
fn without_leading_setup(script: &str) -> &str {
    let mut text = script.trim_start();
    loop {
        let skipped = leading_cd_len(text)
            .filter(|length| !runs_code(&text[..*length]))
            .or_else(|| setup_line_len(text));
        match skipped {
            Some(length) if length > 0 => text = text[length..].trim_start(),
            _ => return text,
        }
    }
}

fn setup_line_len(text: &str) -> Option<usize> {
    setup_prefix_len(text).or_else(|| plain_assignment_line_len(text))
}

fn setup_prefix_len(text: &str) -> Option<usize> {
    if text.starts_with('#') {
        let line_end = text.find('\n').map_or(text.len(), |index| index + 1);
        return Some(skip_whitespace(text, line_end));
    }
    if text.starts_with("\\\r\n") {
        return Some(skip_whitespace(text, 3));
    }
    if text.starts_with("\\\n") {
        return Some(skip_whitespace(text, 2));
    }
    if !text.starts_with("set") {
        return None;
    }
    let bytes = text.as_bytes();
    let mut cursor = 3;
    let mut options = 0;
    loop {
        let before = cursor;
        while cursor < bytes.len() && is_horizontal_space(bytes[cursor]) {
            cursor += 1;
        }
        if cursor == before {
            break;
        }
        if !matches!(bytes.get(cursor), Some(b'+' | b'-')) {
            cursor = before;
            break;
        }
        cursor += 1;
        let word_start = cursor;
        while bytes
            .get(cursor)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            cursor += 1;
        }
        if cursor == word_start {
            cursor = before;
            break;
        }
        let mut probe = cursor;
        while probe < bytes.len() && is_horizontal_space(bytes[probe]) {
            probe += 1;
        }
        if probe > cursor
            && bytes
                .get(probe)
                .is_some_and(|byte| byte.is_ascii_lowercase())
        {
            let mut lower_end = probe;
            while lower_end < bytes.len() && bytes[lower_end].is_ascii_lowercase() {
                lower_end += 1;
            }
            cursor = lower_end;
        }
        options += 1;
    }
    if options == 0 {
        return None;
    }
    while cursor < bytes.len() && (is_horizontal_space(bytes[cursor]) || bytes[cursor] == b'\r') {
        cursor += 1;
    }
    let after_separator = if text[cursor..].starts_with("&&") {
        cursor + 2
    } else if matches!(bytes.get(cursor), Some(b';' | b'\n')) {
        cursor + 1
    } else {
        return None;
    };
    Some(skip_whitespace(text, after_separator))
}

fn plain_assignment_line_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut cursor = 0;
    if text.starts_with("export") {
        let mut after = 6;
        while after < bytes.len() && is_horizontal_space(bytes[after]) {
            after += 1;
        }
        if after > 6 {
            cursor = after;
        }
    }
    let first = *bytes.get(cursor)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    cursor += 1;
    while bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'=') {
        return None;
    }
    cursor += 1;
    if bytes.get(cursor) == Some(&b'"') {
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor] != b'"' {
            let byte = bytes[cursor];
            if !(byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'.' | b'/' | b':' | b'$' | b'@' | b'%' | b'+' | b'~' | b'-' | b' '
                ))
            {
                return None;
            }
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            return None;
        }
        cursor += 1;
    } else if bytes.get(cursor) == Some(&b'\'') {
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor] != b'\'' {
            if matches!(bytes[cursor], b'\r' | b'\n') {
                return None;
            }
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'\'') {
            return None;
        }
        cursor += 1;
    } else {
        while bytes.get(cursor).is_some_and(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    *byte,
                    b'_' | b'.' | b'/' | b':' | b'$' | b'@' | b'%' | b'+' | b'~' | b'-'
                )
        }) {
            cursor += 1;
        }
    }
    while cursor < bytes.len() && is_horizontal_space(bytes[cursor]) {
        cursor += 1;
    }
    if cursor == bytes.len() {
        return Some(cursor);
    }
    if bytes[cursor] == b'\r' {
        if bytes.get(cursor + 1) != Some(&b'\n') {
            return None;
        }
        cursor += 2;
    } else if bytes[cursor] == b'\n' {
        cursor += 1;
    } else {
        return None;
    }
    Some(skip_whitespace(text, cursor))
}

fn runs_code(text: &str) -> bool {
    if text.contains('`') || text.contains('<') || text.contains('>') || text.contains("$(") {
        return true;
    }
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '(' {
            return true;
        }
    }
    false
}

fn leading_cd_len(text: &str) -> Option<usize> {
    if !text.starts_with("cd") {
        return None;
    }
    let bytes = text.as_bytes();
    if !bytes.get(2).is_some_and(|byte| is_horizontal_space(*byte)) {
        return None;
    }
    let mut path_start = 2;
    while path_start < bytes.len() && is_horizontal_space(bytes[path_start]) {
        path_start += 1;
    }
    let path_end = cd_path_end(text, path_start)?;
    cd_separator_end(text, path_end)
}

fn cd_path_end(text: &str, start: usize) -> Option<usize> {
    if text.as_bytes().get(start) == Some(&b'"') {
        if let Some(end) = quoted_cd_path_end(text, start) {
            if cd_separator_end(text, end).is_some() {
                return Some(end);
            }
        }
    }
    unquoted_cd_path_end(text, start)
}

fn quoted_cd_path_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => {
                let mut end = cursor;
                while end < bytes.len() && bytes[end] == b'\\' {
                    end += 1;
                }
                let backslashes = end - cursor;
                if bytes.get(end) == Some(&b'"') {
                    if backslashes.is_multiple_of(2) {
                        return Some(end + 1);
                    }
                    if quote_closes_before_separator(text, end + 1) {
                        return Some(end + 1);
                    }
                    cursor = end + 1;
                } else {
                    cursor = end;
                }
            }
            b'"' => return Some(cursor + 1),
            _ => cursor += 1,
        }
    }
    None
}

fn quote_closes_before_separator(text: &str, after_quote: usize) -> bool {
    let cursor = skip_whitespace(text, after_quote);
    let rest = &text[cursor..];
    rest.starts_with("&&") || rest.starts_with(';')
}

fn unquoted_cd_path_end(text: &str, start: usize) -> Option<usize> {
    let mut ends = Vec::new();
    let mut cursor = start;
    while let Some(end) = cd_path_token_end(text, cursor) {
        cursor = end;
        ends.push(end);
    }
    for &end in ends.iter().rev() {
        if trailing_windows_backslash(text, end) && cd_separator_end(text, end + 1).is_some() {
            return Some(end + 1);
        }
        if cd_separator_end(text, end).is_some() {
            return Some(end);
        }
    }
    None
}

fn cd_path_token_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let byte = *bytes.get(start)?;
    if byte == b'\\' {
        let next = text[start + 1..].chars().next()?;
        if next.is_whitespace() {
            if next != ' ' {
                return None;
            }
            let after_space = text[start + 2..].chars().next()?;
            if after_space.is_whitespace() || matches!(after_space, ';' | '&' | '|') {
                return None;
            }
            return Some(start + 2);
        }
        return Some(start + 1 + next.len_utf8());
    }
    if byte == b'"' || byte == b'\'' {
        let mut cursor = start + 1;
        while cursor < bytes.len() {
            if bytes[cursor] == byte {
                return Some(cursor + 1);
            }
            cursor += 1;
        }
        return None;
    }
    if byte.is_ascii_whitespace() || matches!(byte, b';' | b'&' | b'|' | b'"' | b'\'') {
        return None;
    }
    let length = text[start..].chars().next()?.len_utf8();
    Some(start + length)
}

fn trailing_windows_backslash(text: &str, end: usize) -> bool {
    if text.as_bytes().get(end) != Some(&b'\\') {
        return false;
    }
    let rest = &text[end + 1..];
    if rest.chars().next().is_some_and(char::is_whitespace) {
        return true;
    }
    if let Some(tail) = rest.strip_prefix(';') {
        return tail.chars().next().is_some_and(char::is_whitespace);
    }
    if let Some(tail) = rest.strip_prefix("&&") {
        return tail.chars().next().is_some_and(char::is_whitespace);
    }
    false
}

fn cd_separator_end(text: &str, path_end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let cursor = skip_char_whitespace(text, path_end);
    let after_operator = if text[cursor..].starts_with("&&") {
        Some(cursor + 2)
    } else if bytes.get(cursor) == Some(&b';') {
        Some(cursor + 1)
    } else {
        None
    };
    if let Some(end) = after_operator {
        return Some(skip_char_whitespace(text, end));
    }
    let mut cursor = path_end;
    while cursor < bytes.len() && is_horizontal_space(bytes[cursor]) {
        cursor += 1;
    }
    if text[cursor..].starts_with("\r\n") {
        cursor += 2;
    } else if bytes.get(cursor) == Some(&b'\n') {
        cursor += 1;
    } else {
        return None;
    }
    Some(skip_char_whitespace(text, cursor))
}

fn strip_leading_cd(text: &str) -> &str {
    leading_cd_len(text).map_or(text, |length| &text[length..])
}

/// Drops one leading `NAME=value` (with an optional `export`), reading the
/// value past quotes and nested `$(...)`, and any `;` or `&&` after it.
fn strip_leading_assignment(text: &str) -> &str {
    let trimmed = text.trim_start();
    let body = match trimmed.strip_prefix("export") {
        Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
        _ => trimmed,
    };
    let name_len = body
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_')
        .map(|(index, ch)| index + ch.len_utf8())
        .last()
        .unwrap_or(0);
    if name_len == 0 {
        return text;
    }
    let starts_legal = body
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
    if !starts_legal {
        return text;
    }
    let Some(value) = body[name_len..].strip_prefix('=') else {
        return text;
    };
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut end = value.len();
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' || ch == '`' {
            quote = Some(ch);
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && (ch.is_whitespace() || matches!(ch, ';' | '&' | '|')) {
            end = index;
            break;
        }
    }
    let remainder = value[end..].trim_start();
    remainder
        .strip_prefix("&&")
        .or_else(|| remainder.strip_prefix(';'))
        .unwrap_or(remainder)
        .trim_start()
}

fn tidy_no_command_word(text: &str) -> bool {
    let text = text.trim();
    let prefix_len = text
        .char_indices()
        .find(|(_, ch)| !(ch.is_whitespace() || matches!(ch, '…' | '&' | ';' | '|')))
        .map_or(text.len(), |(index, _)| index);
    let rest = &text[prefix_len..];
    rest.is_empty() || rest.starts_with('#')
}

/// Why a harness is retrying a transient provider error. The TUI names the
/// kind so a rate limit is not mistaken for a dropped connection.
/// What a provider-native compaction did. `before` and `after` are the context
/// sizes the provider reported around the compaction item, when it reports
/// them, so the caller can show the exact drop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactOutcome {
    pub compacted: bool,
    pub before: Option<i64>,
    pub after: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryKind {
    RateLimited,
    ServerError,
    ConnectionError,
    Temporary,
}

impl RetryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RetryKind::RateLimited => "rate_limited",
            RetryKind::ServerError => "server_error",
            RetryKind::ConnectionError => "connection_error",
            RetryKind::Temporary => "temporary_error",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RetryKind::RateLimited => "rate limited",
            RetryKind::ServerError => "server error",
            RetryKind::ConnectionError => "connection dropped",
            RetryKind::Temporary => "temporary error",
        }
    }
}

/// The Baton profile a turn resolved when it started. Adapters leave
/// `Unspecified`; the runtime forwarder fills `ProviderEntry` or `Named` so a
/// profile edit in flight cannot relabel the rate limits the turn reported.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TurnProfileSnapshot {
    #[default]
    Unspecified,
    ProviderEntry,
    Named(String),
}

impl TurnProfileSnapshot {
    pub fn from_profile(profile: Option<String>) -> Self {
        match profile {
            Some(name) => Self::Named(name),
            None => Self::ProviderEntry,
        }
    }
}

#[derive(Debug)]
pub enum TurnEvent {
    ProviderTurnId {
        id: String,
    },
    /// The provider session id as soon as the adapter knows it, even if the
    /// turn later fails. The engine persists it for resume, fork, and rewind.
    ProviderSession {
        native_session_id: String,
        rollout_path: Option<String>,
    },
    TextDelta {
        text: String,
    },
    /// A harness reasoning summary or trace. The transcript shows it as a dim
    /// thinking block while the turn runs and clears it when the turn settles.
    ReasoningDelta {
        text: String,
    },
    AssistantText {
        text: String,
    },
    /// A harness warning the user should see without failing the turn, such as
    /// a permission-mode fallback.
    Notice {
        text: String,
    },
    /// The harness is retrying a transient provider error. `message` is the
    /// harness text, bounded before it reaches the transcript.
    RetryActivity {
        kind: RetryKind,
        message: String,
    },
    /// A predicted next prompt the harness offered after the turn's result.
    /// The TUI shows it in an empty composer; it never joins the transcript.
    PromptSuggestion {
        text: String,
    },
    /// A harness-reported thread goal. A null goal clears it; the status
    /// carries active, paused, blocked, limited, or complete lifecycle state.
    ThreadGoal {
        goal: Option<String>,
        status: GoalStatus,
    },
    /// A Claude goal check carried by injected Stop hook feedback or a goal
    /// check-in. `objective` is the label from the provider frame; the store
    /// counts it only when it names the thread's current goal.
    GoalCheck {
        objective: String,
        reason: String,
    },
    /// The harness kept its own model after a pick it did not apply. The TUI
    /// records the kept model on the thread so the declined pick is not
    /// replayed on the next turn.
    ModelKept {
        model: String,
    },
    ToolStarted {
        id: Option<String>,
        tool: String,
        detail: Option<String>,
    },
    ToolCompleted {
        id: Option<String>,
        tool: String,
        detail: Option<String>,
        exit_code: Option<i64>,
        /// The user declined the call before it ran, so there is no exit code
        /// even when the provider sends a sentinel.
        declined: bool,
    },
    /// A tool call's structured arguments as compact JSON. The TUI parses
    /// this back so an expanded row can show an argument table; the row label
    /// keeps the one-line summary for the collapsed form.
    ToolInput {
        id: Option<String>,
        input: String,
    },
    /// The command's own output, kept apart from the row label so the TUI can
    /// show it only when the row is expanded.
    ToolOutput {
        id: Option<String>,
        output: String,
    },
    /// A status line a running tool reported. It replaces the row's detail
    /// without starting a new row, so a long task-backed call stays readable.
    ToolProgress {
        id: Option<String>,
        label: String,
    },
    /// A unified patch the harness reported for this turn. The engine stores
    /// it as the turn diff only when the checkpoint has no diff of its own.
    /// `fallback` marks an OpenCode provider-format patch: the engine appends
    /// it after native and `metadata.files` patches under the diff line cap.
    DiffPatch {
        text: String,
        fallback: bool,
    },
    /// The current background command and monitor roster for a turn. The
    /// adapter sends a replacement level on every roster change.
    BackgroundTasks {
        tasks: Vec<BackgroundTask>,
    },
    ApprovalRequest {
        id: String,
        kind: String,
        summary: String,
        choices: Vec<ApprovalChoice>,
        respond: oneshot::Sender<ApprovalDecision>,
    },
    QuestionRequest {
        id: String,
        questions: Vec<QuestionPrompt>,
        /// The native child thread that asked, when it differs from the
        /// thread that started the turn.
        source: Option<String>,
        respond: oneshot::Sender<Vec<QuestionAnswer>>,
    },
    PlanUpdated {
        provider: crate::types::ProviderKey,
        plan_id: Option<String>,
        turn_id: Option<String>,
        entries: Vec<PlanEntry>,
        explanation: Option<String>,
    },
    PlanRemoved {
        provider: crate::types::ProviderKey,
        plan_id: String,
    },
    Usage {
        usage: TurnUsage,
    },
    /// The model-reported context window, when the harness names one. A
    /// harness that never reports one leaves every percentage unknown.
    ContextWindow {
        tokens: i64,
    },
    /// The latest request's context tokens when a harness reports its own
    /// used total instead of a usage breakdown.
    ContextUsed {
        tokens: i64,
    },
    /// A provider-reported rate-limit snapshot. Providers that do not report
    /// one leave the harness in an explicit unknown state.
    RateLimits {
        provider: crate::types::ProviderId,
        /// The stored harness name this snapshot belongs to. A configured
        /// agent keeps its own key instead of cooling the nearest built-in.
        key: crate::types::ProviderKey,
        info: Box<crate::types::RateLimitInfo>,
        /// The Baton profile snapshot the turn resolved at start. The runtime
        /// forwarder fills it; adapters leave `Unspecified`.
        profile: TurnProfileSnapshot,
        /// The native Codex profile digest that was active when the turn
        /// started. The runtime forwarder fills it; adapters leave it `None`.
        codex_profile_digest: Option<String>,
    },
    /// A child agent started. The id is the provider's tool call or child
    /// thread id when it exposes one. The effort is the configured reasoning
    /// effort when the harness reports one, and stays unset when it does not.
    SubagentStarted {
        id: Option<String>,
        name: String,
        detail: Option<String>,
        effort: Option<String>,
    },
    /// A child agent finished, failed, or was interrupted. The effort can
    /// supersede the value requested at spawn with the effective setting.
    SubagentFinished {
        id: Option<String>,
        name: String,
        status: String,
        detail: Option<String>,
        effort: Option<String>,
    },
    TurnCompleted {
        final_text: String,
        usage: Option<TurnUsage>,
        native_session_id: Option<String>,
        rollout_path: Option<String>,
    },
    TurnInterrupted {
        reason: Option<String>,
    },
    TurnFailed {
        error: String,
    },
}

pub type TurnEventSender = std::sync::mpsc::Sender<TurnEvent>;

/// The redacting forwarder for events a provider emits after `start_turn`
/// returns, such as a next-prompt prediction computed off the turn path. The
/// runtime rebuilds one per turn, already bound to the thread and secrets, so
/// a late event reaches the TUI exactly like an in-turn one.
pub type LateTurnEventSender = std::sync::Arc<dyn Fn(TurnEvent) + Send + Sync>;

/// Signals the runtime engine that a harness sent self-started work after its
/// last turn settled. The engine opens an inferred wake turn for the thread
/// when the adapter still has that work pending.
pub type WakeTurnSender = std::sync::Arc<dyn Fn(String) + Send + Sync>;

/// What a self-started wake turn needs: the thread it belongs to, the Baton
/// turn number the runtime allocated, the working directory, and the
/// interruption signal.
pub struct WakeTurnInput {
    pub thread_id: String,
    pub turn: i64,
    pub cwd: String,
    pub cancel: tokio::sync::watch::Receiver<bool>,
}

/// A tool call's structured input as compact JSON, bounded before it reaches
/// the event channel. Values keep their JSON escapes, so a string's SGR color
/// survives the round trip and the TUI can render it in the argument table.
pub(crate) fn tool_input_json(value: &serde_json::Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let text = serde_json::to_string(value).ok()?;
    if text.chars().count() > 16384 {
        let mut bounded: String = text.chars().take(16383).collect();
        bounded.push('…');
        return Some(bounded);
    }
    Some(text)
}

/// Sends a tool's start row and, when the adapter has it, its structured
/// input. Keeping the pair together stops a new adapter from emitting input
/// before the row that owns it.
pub(crate) fn emit_tool_started(
    emit: &TurnEventSender,
    id: Option<String>,
    tool: String,
    detail: Option<String>,
    input: Option<String>,
) {
    let input_id = id.clone();
    let _ = emit.send(TurnEvent::ToolStarted { id, tool, detail });
    if let Some(input) = input {
        let _ = emit.send(TurnEvent::ToolInput {
            id: input_id,
            input,
        });
    }
}

/// The three decisions every provider protocol can express. Providers with a
/// wider choice set, such as ACP permission options, replace these with their
/// own labels and ids.
pub fn standard_approval_choices() -> Vec<ApprovalChoice> {
    vec![
        ApprovalChoice {
            id: "accept".into(),
            label: "Allow once".into(),
            kind: "allow_once".into(),
        },
        ApprovalChoice {
            id: "accept_always".into(),
            label: "Allow for session".into(),
            kind: "allow_always".into(),
        },
        ApprovalChoice {
            id: "deny".into(),
            label: "Deny".into(),
            kind: "reject_once".into(),
        },
    ]
}

/// The harness turn an adapter is driving right now. Adapters publish this as
/// one value so a steer validates the baton turn and routes with the native
/// ids without reading a half-updated pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTurn {
    pub thread_id: String,
    pub turn: i64,
    /// Harness conversation id used to address the turn.
    pub native_thread_id: String,
    /// Harness turn id once the harness reports one.
    pub native_turn_id: Option<String>,
}

/// A steer is scoped to the baton turn the user saw running.
#[derive(Debug, Clone)]
pub struct SteerRequest {
    pub thread_id: String,
    pub turn: i64,
    pub text: String,
}

/// What happened to a steer. Only `Delivered` earns a user echo and a stored
/// message; every other outcome falls back to the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerOutcome {
    Delivered,
    StaleTurn,
    Unavailable(String),
}

pub type SteerFuture = std::pin::Pin<Box<dyn std::future::Future<Output = SteerOutcome> + Send>>;
pub type SteerHandle = std::sync::Arc<dyn Fn(SteerRequest) -> SteerFuture + Send + Sync>;

const TERMINAL_ESCAPE: u8 = 0x1b;
const JSON_OBJECT: u8 = b'{';
const MAX_ESCAPE_PREFIX_BYTES: usize = 64 * 1024;

/// A shell wrapper can set its tab title or color and then start the harness
/// with no newline, gluing the escape sequence to the first JSON line. Strip
/// only complete leading escape sequences and only when they end at `{`.
fn terminal_escape_end(bytes: &[u8], start: usize) -> Option<usize> {
    match *bytes.get(start + 1)? {
        b'[' => {
            let mut index = start + 2;
            while index < bytes.len() {
                if (0x40..=0x7e).contains(&bytes[index]) {
                    return Some(index + 1);
                }
                index += 1;
            }
            None
        }
        b']' => {
            let mut index = start + 2;
            while index < bytes.len() {
                if bytes[index] == 0x07 {
                    return Some(index + 1);
                }
                if bytes[index] == TERMINAL_ESCAPE && bytes.get(index + 1) == Some(&b'\\') {
                    return Some(index + 2);
                }
                index += 1;
            }
            None
        }
        b'P' | b'X' | b'^' | b'_' => {
            let mut index = start + 2;
            while index + 1 < bytes.len() {
                if bytes[index] == TERMINAL_ESCAPE && bytes[index + 1] == b'\\' {
                    return Some(index + 2);
                }
                index += 1;
            }
            None
        }
        0x20..=0x2f => {
            let mut index = start + 1;
            while index < bytes.len() && (0x20..=0x2f).contains(&bytes[index]) {
                index += 1;
            }
            if index < bytes.len() && (0x30..=0x7e).contains(&bytes[index]) {
                Some(index + 1)
            } else {
                None
            }
        }
        0x00..=0x1f | 0x7f => None,
        _ => Some(start + 2),
    }
}

pub(crate) fn without_terminal_escape_prefix(line: &str) -> &str {
    let bytes = line.as_bytes();
    let limit = bytes.len().min(MAX_ESCAPE_PREFIX_BYTES);
    let mut end = 0;
    while end < limit && bytes[end] == TERMINAL_ESCAPE {
        match terminal_escape_end(&bytes[..limit], end) {
            Some(next) => end = next,
            None => return line,
        }
    }
    if bytes.get(end) == Some(&JSON_OBJECT) {
        &line[end..]
    } else {
        line
    }
}

#[async_trait]
pub trait LineReader: Send {
    async fn read_line(&mut self) -> Result<Option<String>>;
}

#[async_trait]
pub trait LineWriter: Send {
    async fn write_line(&mut self, line: &str) -> Result<()>;
    async fn shutdown(&mut self) -> Result<()>;
}

pub type TransportHalves = (Box<dyn LineReader>, Box<dyn LineWriter>);

pub struct ChildReader {
    reader: BufReader<tokio::process::ChildStdout>,
}

#[async_trait]
impl LineReader for ChildReader {
    async fn read_line(&mut self) -> Result<Option<String>> {
        let mut line = String::new();
        let bytes = self.reader.read_line(&mut line).await?;
        if bytes == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        Ok(Some(without_terminal_escape_prefix(line).to_string()))
    }
}

pub struct ChildWriter {
    stdin: Option<tokio::process::ChildStdin>,
    child: Option<Child>,
    cleanup: Option<Box<dyn FnOnce() + Send>>,
}

#[async_trait]
impl LineWriter for ChildWriter {
    async fn write_line(&mut self, line: &str) -> Result<()> {
        match self.stdin.as_mut() {
            Some(stdin) => {
                stdin.write_all(line.as_bytes()).await?;
                stdin.write_all(b"\n").await?;
                stdin.flush().await?;
                Ok(())
            }
            None => anyhow::bail!("child stdin closed"),
        }
    }

    async fn shutdown(&mut self) -> Result<()> {
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
        }
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
        Ok(())
    }
}

impl Drop for ChildWriter {
    fn drop(&mut self) {
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
    }
}

pub fn child_halves(child: Child) -> Result<TransportHalves> {
    child_halves_with_cleanup(child, None)
}

pub fn child_halves_with_cleanup(
    child: Child,
    cleanup: Option<Box<dyn FnOnce() + Send>>,
) -> Result<TransportHalves> {
    let mut child = child;
    let stdin = child.stdin.take().expect("child stdin piped");
    let stdout = child.stdout.take().expect("child stdout piped");
    Ok((
        Box::new(ChildReader {
            reader: BufReader::new(stdout),
        }),
        Box::new(ChildWriter {
            stdin: Some(stdin),
            child: Some(child),
            cleanup,
        }),
    ))
}

pub struct DuplexReader {
    reader: BufReader<tokio::io::DuplexStream>,
}

pub struct DuplexWriter {
    write: tokio::io::DuplexStream,
}

#[async_trait]
impl LineReader for DuplexReader {
    async fn read_line(&mut self) -> Result<Option<String>> {
        let mut line = String::new();
        let bytes = self.reader.read_line(&mut line).await?;
        if bytes == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        Ok(Some(without_terminal_escape_prefix(line).to_string()))
    }
}

#[async_trait]
impl LineWriter for DuplexWriter {
    async fn write_line(&mut self, line: &str) -> Result<()> {
        self.write.write_all(line.as_bytes()).await?;
        self.write.write_all(b"\n").await?;
        self.write.flush().await?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<()> {
        Ok(())
    }
}

pub fn duplex_halves(
    buffer_size: usize,
) -> (
    TransportHalves,
    tokio::io::DuplexStream,
    tokio::io::DuplexStream,
) {
    let (client_write, server_read) = tokio::io::duplex(buffer_size);
    let (server_write, client_read) = tokio::io::duplex(buffer_size);
    (
        (
            Box::new(DuplexReader {
                reader: BufReader::new(client_read),
            }),
            Box::new(DuplexWriter {
                write: client_write,
            }),
        ),
        server_read,
        server_write,
    )
}

#[async_trait]
pub trait BatonAdapter: Send {
    /// The stored name of this harness. A built-in adapter returns its own
    /// name; a configured agent keeps the name a user gave it.
    fn id(&self) -> crate::types::ProviderKey;
    /// The built-in harness this adapter implements, when it is one. Capability
    /// checks read this instead of the stored name.
    fn builtin(&self) -> Option<crate::types::ProviderId> {
        self.id().builtin()
    }
    /// Optional live lifecycle handle. Real adapters return a handle; test
    /// adapters that do not track a session leave the default.
    fn lifecycle(&self) -> Option<AdapterLifecycle> {
        None
    }
    fn interrupt_handle(&self) -> std::sync::Arc<dyn Fn() + Send + Sync>;
    /// Providers that can inject a correction into a live turn return a
    /// handle here. The engine falls back to queueing when this is None or
    /// when the handle cannot reach an active turn.
    fn steer_handle(&self) -> Option<SteerHandle> {
        None
    }
    /// Live model discovery. The default empty list tells the caller to keep
    /// the static catalog; only adapters with a reliable catalog endpoint
    /// override this. A listing carries the harness-reported reasoning efforts
    /// for the model when the catalog exposes them.
    async fn list_models(
        &mut self,
        _input: ModelListInput,
    ) -> Result<Vec<crate::models::ModelListing>> {
        Ok(Vec::new())
    }
    /// Reads an account-level rate-limit snapshot without starting a turn.
    /// Providers with no such endpoint keep the explicit unknown state.
    async fn read_rate_limits(
        &mut self,
        _auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::RateLimitInfo>> {
        Ok(None)
    }
    /// Spends one banked reset credit. Harnesses without reset credits keep
    /// the default refusal so the caller can report it without guessing.
    async fn consume_rate_limit_reset_credit(
        &mut self,
        _auth_env: &[(String, String)],
        _idempotency_key: &str,
        _credit_id: Option<&str>,
    ) -> Result<crate::types::RateLimitResetCreditOutcome> {
        anyhow::bail!("{} does not support reset credit redemption", self.id())
    }
    /// Reads account-level usage for the signed-in member without starting a
    /// turn. Providers with no such endpoint keep the explicit unknown.
    async fn read_account_usage(
        &mut self,
        _auth_env: &[(String, String)],
    ) -> Result<Option<crate::types::AccountUsageInfo>> {
        Ok(None)
    }
    /// Provider-native conversation fork. Returning None means this provider
    /// has no native fork and the caller must keep the transcript fallback.
    async fn fork_session(&mut self, _input: ForkSessionInput) -> Result<Option<String>> {
        Ok(None)
    }
    /// Provider-native conversation rollback. Returning false means the
    /// provider cannot revert its own history.
    async fn revert_session(&mut self, _input: RevertSessionInput) -> Result<bool> {
        Ok(false)
    }
    /// Provider-native context compaction. An outcome with `compacted: false`
    /// means the provider cannot compact its own history.
    async fn compact_session(&mut self, _input: CompactSessionInput) -> Result<CompactOutcome> {
        Ok(CompactOutcome::default())
    }
    /// Archives a finished native session so the harness's own history stops
    /// listing it. `name` is the thread's task title; a harness that keeps its
    /// own display names may set it before archiving. Returns true when the
    /// harness accepted the archive; the default keeps the session where the
    /// harness stored it.
    async fn archive_session(
        &mut self,
        _native_session_id: &str,
        _name: Option<&str>,
    ) -> Result<bool> {
        Ok(false)
    }
    /// Starts a runtime before the first turn. The default is a no-op for
    /// harnesses that spawn their transport per turn. A warm failure is
    /// opportunistic: the next turn retries the normal start path.
    async fn warm(&mut self, _input: WarmInput) -> Result<()> {
        Ok(())
    }
    /// Installs the sender for events that arrive after `start_turn` returns.
    /// The runtime calls this before each turn with a closure bound to the
    /// turn's thread and redaction keys. Harnesses without late events keep
    /// the no-op default.
    fn set_late_event_sender(&mut self, _sender: LateTurnEventSender) {}
    /// Installs the sender the adapter signals when self-started work arrives
    /// while it is idle. The runtime calls this before each turn.
    fn set_wake_sender(&mut self, _sender: WakeTurnSender) {}
    /// Whether a self-started update is waiting for a wake turn on this thread.
    fn has_pending_wake(&self, _thread_id: &str) -> bool {
        false
    }
    /// Streams a turn the harness began on its own. The adapter owns when it
    /// ends: a quiet timer, the agent's own end, or a cancel.
    async fn wake_turn(&mut self, _input: WakeTurnInput, _emit: TurnEventSender) -> Result<()> {
        anyhow::bail!("{} does not support self-started wake turns", self.id())
    }
    async fn start_turn(
        &mut self,
        input: TurnStartInput,
        session: Option<NativeSessionRef>,
        emit: TurnEventSender,
    ) -> Result<()>;
    async fn dispose(&mut self) -> Result<()>;
}

pub mod acp;
pub mod claude;
pub mod codex;
pub mod opencode;

pub use acp::AcpAdapter;
pub use claude::ClaudeAdapter;
pub use codex::CodexAdapter;
pub use opencode::OpenCodeAdapter;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn tool_input_json_keeps_escaped_sgr_and_bounds_large_values() {
        let value = serde_json::json!({
            "note": "\u{1b}[38;2;255;0;0mRED\u{1b}[0m",
            "limit": 5,
        });
        let input = tool_input_json(&value).expect("object input");
        assert!(input.contains("\\u001b[38;2;255;0;0mRED"), "{input}");
        let parsed: serde_json::Value = serde_json::from_str(&input).expect("valid JSON");
        assert_eq!(
            parsed.get("note").and_then(serde_json::Value::as_str),
            Some("\u{1b}[38;2;255;0;0mRED\u{1b}[0m")
        );
        assert_eq!(tool_input_json(&serde_json::Value::Null), None);
        let large = serde_json::json!({"text": "x".repeat(20000)});
        let bounded = tool_input_json(&large).expect("bounded input");
        assert_eq!(bounded.chars().count(), 16384);
        assert!(bounded.ends_with('…'), "{bounded}");
    }

    #[test]
    fn output_tail_strips_osc_and_dcs_sequences() {
        assert_eq!(
            detail_with_output(
                "run",
                Some("before\u{1b}]0;title\u{7}after\u{1b}Ppayload\u{1b}\\end")
            ),
            "run | beforeafterend"
        );
    }

    #[test]
    fn a_tidy_command_drops_a_leading_cd_and_assignments() {
        assert_eq!(tidy_command("cd /repo && cargo test"), "cargo test");
        assert_eq!(tidy_command("cd /repo; cargo test"), "cargo test");
        assert_eq!(tidy_command("FOO=1 BAR=2 cargo test"), "cargo test");
        assert_eq!(tidy_command("export FOO=1 && cargo test"), "cargo test");
        assert_eq!(tidy_command("cd /repo && FOO=1 cargo test"), "cargo test");
        assert_eq!(
            tidy_command("  cd /repo   &&   FOO=1   cargo test  "),
            "cargo test"
        );
    }

    #[test]
    fn a_tidy_command_keeps_quoted_paths_and_values_whole() {
        assert_eq!(tidy_command("cd \"/a b/c\" && echo hi"), "echo hi");
        assert_eq!(
            tidy_command("cd '/a b/c' && FOO=\"x y\" cargo test"),
            "cargo test"
        );
        assert_eq!(
            tidy_command("FOO=$(printf '%s' x) cargo test"),
            "cargo test"
        );
    }

    #[test]
    fn a_tidy_command_returns_setup_only_text_unchanged() {
        assert_eq!(tidy_command("cd /repo &&"), "cd /repo &&");
        assert_eq!(tidy_command("FOO=1"), "FOO=1");
        assert_eq!(tidy_command("cd /repo"), "cd /repo");
        assert_eq!(tidy_command(""), "");
    }

    #[test]
    fn a_tidy_command_keeps_only_the_first_non_blank_line_after_setup() {
        assert_eq!(tidy_command("\n\n  cargo test  \nnext"), "cargo test");
        assert_eq!(
            tidy_command("cd /repo &&\nFALSE=1 cargo test"),
            "cargo test"
        );
    }

    #[test]
    fn a_tidy_command_skips_comments_and_set_lines() {
        assert_eq!(tidy_command("# setup\ncargo test"), "cargo test");
        assert_eq!(
            tidy_command("# setup\nset -euo pipefail\ncargo test"),
            "cargo test"
        );
        assert_eq!(tidy_command("set -e && cargo test"), "cargo test");
        assert_eq!(tidy_command("set +e; cargo test"), "cargo test");
        assert_eq!(tidy_command("\\\ncargo test"), "cargo test");
        assert_eq!(tidy_command("# only setup"), "# only setup");
        assert_eq!(tidy_command("set -e"), "set -e");
    }

    #[test]
    fn a_tidy_command_reads_backtick_values_whole() {
        assert_eq!(
            tidy_command("SHA=`git rev-parse --short HEAD` pnpm build"),
            "pnpm build"
        );
        assert_eq!(
            tidy_command("export SHA=`git rev-parse HEAD` && pnpm build"),
            "pnpm build"
        );
        assert_eq!(
            tidy_command("SHA=`git rev-parse HEAD`"),
            "SHA=`git rev-parse HEAD`"
        );
    }

    #[test]
    fn a_tidy_command_joins_continued_setup_lines() {
        assert_eq!(
            tidy_command("NODE_ENV=production \\\n  pnpm build"),
            "pnpm build"
        );
        assert_eq!(
            tidy_command("export NODE_ENV=production \\\r\n  pnpm build"),
            "pnpm build"
        );
        assert_eq!(tidy_command("cd /repo \\\n  && cargo test"), "cargo test");
        assert_eq!(tidy_command("cargo \\\n  test"), "cargo test");
        assert_eq!(tidy_command("echo a\\\nb"), "echo a\\");
    }

    #[test]
    fn a_tidy_command_reads_backslash_paths_and_windows_cd() {
        assert_eq!(
            tidy_command(r"cd /Users/a/Library/Application\ Support/app && pnpm test"),
            "pnpm test"
        );
        assert_eq!(tidy_command(r#"cd "a \"b\" c"; pnpm test"#), "pnpm test");
        assert_eq!(
            tidy_command(r#"cd "C:\Program Files\" && pnpm test"#),
            "pnpm test"
        );
        assert_eq!(tidy_command(r"cd C:\foo\ && pnpm test"), "pnpm test");
        assert_eq!(tidy_command(r"cd C:\proj\; npm test"), "npm test");
        assert_eq!(tidy_command(r"cd C:\foo\&& x"), "x");
        assert_eq!(tidy_command(r"cd /tmp/a\ b\;c && pnpm test"), "pnpm test");
        assert_eq!(
            tidy_command(r"cd /tmp/a\ b && cd repo;make; pwd"),
            "make; pwd"
        );
        assert_eq!(tidy_command(r#"cd ~/"a&&b" && make"#), "make");
        assert_eq!(tidy_command(r#"cd a"x;y"b && ls"#), "ls");
        assert_eq!(tidy_command(r"cd /a\;b; ls"), "ls");
        assert_eq!(tidy_command(r"cd /a\&\&b && ls"), "ls");
        assert_eq!(
            tidy_command(r"cd C:\foo\ &&pnpm test;echo"),
            "pnpm test;echo"
        );
        assert_eq!(
            tidy_command(r"cd repo;cat My\ File; echo done"),
            r"cat My\ File; echo done"
        );
        assert_eq!(
            tidy_command(r"cd repo\\;./My\ Script; pwd"),
            r"./My\ Script; pwd"
        );
        assert_eq!(
            tidy_command(r#"cd "a\\" || echo "; rm""#),
            r#"cd "a\\" || echo "; rm""#
        );
        assert_eq!(tidy_command(r#"cd "C:\foo\bar" && pnpm test"#), "pnpm test");
        assert_eq!(tidy_command(r"FOO=C:\bar\baz node x.js"), "node x.js");
        assert_eq!(tidy_command(r"FOO='C:\bar\' node x.js"), "node x.js");
        assert_eq!(tidy_command(r#"MSG="fix \"bug" git status"#), "git status");
        assert_eq!(tidy_command(r"DIR=my\ dir node x.js"), "node x.js");
    }

    #[test]
    fn a_tidy_command_keeps_the_first_assignment_of_an_assignment_only_script() {
        assert_eq!(tidy_command("FOO=1\nBAR=2"), "FOO=1");
        assert_eq!(tidy_command("FOO=1\nBAR=2\ncargo test"), "cargo test");
        assert_eq!(tidy_command("FOO=1\n# comment"), "FOO=1");
        assert_eq!(tidy_command("FOO=1\n"), "FOO=1");
    }

    #[test]
    fn output_tail_renders_the_last_carriage_return_frame() {
        assert_eq!(
            detail_with_output("run", Some("download 10%\rdownload 55%\rdownload 100%")),
            "run | download 100%"
        );
    }

    #[test]
    fn output_tail_applies_erase_in_line() {
        assert_eq!(
            detail_with_output("run", Some("working...\r\u{1b}[Kdone")),
            "run | done"
        );
    }

    #[test]
    fn output_tail_applies_a_horizontal_position() {
        assert_eq!(
            detail_with_output("run", Some("abcdef\u{1b}[3GXY")),
            "run | abXYef"
        );
    }

    #[test]
    fn output_tail_applies_hpr_and_vpr_moves() {
        // Neither move exists in the screen crate, so each is rewritten to
        // the equivalent cursor-right or cursor-down move.
        assert_eq!(
            detail_with_output("run", Some("ab\u{1b}[5aZ")),
            "run | ab     Z"
        );
        assert_eq!(detail_with_output("run", Some("top\u{1b}[2eZ")), "run | Z");
    }

    #[test]
    fn output_tail_applies_repeat_and_line_deletion() {
        assert_eq!(detail_with_output("run", Some("x\u{1b}[3b")), "run | xxxx");
        assert_eq!(
            detail_with_output("run", Some("one\ntwo\u{1b}[1A\u{1b}[2K")),
            "run | two"
        );
    }

    #[test]
    fn output_tail_treats_esc_d_and_c1_next_line_as_new_lines() {
        assert_eq!(detail_with_output("run", Some("ab\u{1b}Dcd")), "run | cd");
    }

    #[test]
    fn output_tail_drops_private_mode_sequences() {
        assert_eq!(
            detail_with_output("run", Some("\u{1b}[?25lworking\u{1b}[?25h")),
            "run | working"
        );
    }

    #[test]
    fn output_tail_expands_tabs_to_the_next_stop() {
        assert_eq!(detail_with_output("run", Some("a\tb")), "run | a       b");
        assert_eq!(
            detail_with_output("", Some("12345678\tb")),
            "12345678        b"
        );
    }

    #[test]
    fn output_tail_splits_on_a_c1_next_line() {
        assert_eq!(
            detail_with_output("", Some("web: FAIL\u{85}api: PASS")),
            "api: PASS"
        );
        assert_eq!(
            detail_with_output("run", Some("first\u{85}  second  ")),
            "run | second"
        );
    }

    #[test]
    fn output_tail_splits_on_an_esc_e_next_line() {
        assert_eq!(
            detail_with_output("", Some("web: FAIL\u{1b}Eapi: PASS")),
            "api: PASS"
        );
    }

    #[test]
    fn lifecycle_moves_forward_and_never_resurrects() {
        let lifecycle = AdapterLifecycle::new();
        assert_eq!(lifecycle.state(), AdapterState::Unloaded);
        lifecycle.starting("thread-1");
        assert_eq!(lifecycle.state(), AdapterState::Starting);
        assert_eq!(lifecycle.thread_id().as_deref(), Some("thread-1"));
        lifecycle.turn_running("thread-1");
        assert_eq!(lifecycle.state(), AdapterState::TurnRunning);
        lifecycle.cancelling();
        assert_eq!(lifecycle.state(), AdapterState::Cancelling);
        assert_eq!(lifecycle.thread_id().as_deref(), Some("thread-1"));
        lifecycle.ready();
        assert_eq!(lifecycle.state(), AdapterState::Ready);
        assert_eq!(lifecycle.thread_id(), None);
        lifecycle.disposing();
        assert_eq!(lifecycle.state(), AdapterState::Disposing);
        lifecycle.disposed();
        assert_eq!(lifecycle.state(), AdapterState::Disposed);
        lifecycle.ready();
        lifecycle.starting("thread-2");
        assert_eq!(lifecycle.state(), AdapterState::Disposed);
    }

    #[test]
    fn snapshot_keeps_state_and_owner_together() {
        let lifecycle = AdapterLifecycle::new();
        lifecycle.starting("thread-1");
        assert_eq!(
            lifecycle.snapshot(),
            (AdapterState::Starting, Some("thread-1".to_string()))
        );
        lifecycle.ready();
        assert_eq!(lifecycle.snapshot(), (AdapterState::Ready, None));
        lifecycle.turn_running("thread-2");
        lifecycle.cancelling();
        assert_eq!(
            lifecycle.snapshot(),
            (AdapterState::Cancelling, Some("thread-2".to_string()))
        );
    }

    #[test]
    fn cancelling_without_a_running_turn_is_ignored() {
        let lifecycle = AdapterLifecycle::new();
        lifecycle.cancelling();
        assert_eq!(lifecycle.state(), AdapterState::Unloaded);
        lifecycle.starting("thread-1");
        lifecycle.cancelling();
        assert_eq!(lifecycle.state(), AdapterState::Starting);
        lifecycle.ready();
        lifecycle.cancelling();
        assert_eq!(lifecycle.state(), AdapterState::Ready);
    }

    #[test]
    fn turn_guard_returns_to_ready_but_not_from_disposing() {
        let lifecycle = AdapterLifecycle::new();
        lifecycle.starting("thread-1");
        {
            let _guard = AdapterTurnGuard::new(lifecycle.clone());
            lifecycle.turn_running("thread-1");
        }
        assert_eq!(lifecycle.state(), AdapterState::Ready);

        lifecycle.starting("thread-2");
        let guard = AdapterTurnGuard::new(lifecycle.clone());
        lifecycle.turn_running("thread-2");
        lifecycle.disposing();
        lifecycle.disposed();
        drop(guard);
        assert_eq!(lifecycle.state(), AdapterState::Disposed);
    }

    #[test]
    fn terminal_escape_prefixes_are_stripped_before_json() {
        assert_eq!(
            without_terminal_escape_prefix(r#"{"ok":true}"#),
            r#"{"ok":true}"#
        );
        assert_eq!(
            without_terminal_escape_prefix("\u{1b}]0;{title}\u{7}{\"ok\":true}"),
            r#"{"ok":true}"#
        );
        assert_eq!(
            without_terminal_escape_prefix("\u{1b}[31m\u{1b}[0m{\"ok\":true}"),
            r#"{"ok":true}"#
        );
        assert_eq!(
            without_terminal_escape_prefix("\u{1b}P1;2;3\u{1b}\\{\"ok\":true}"),
            r#"{"ok":true}"#
        );
        assert_eq!(
            without_terminal_escape_prefix("\u{1b}[31mplain"),
            "\u{1b}[31mplain"
        );
        assert_eq!(without_terminal_escape_prefix("plain {"), "plain {");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_child_reader_strips_a_terminal_title_escape() {
        let mut command = tokio::process::Command::new("sh");
        command
            .arg("-c")
            .arg("printf '\\033]0;baton\\007{\"ok\":true}\\n'")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let child = command.spawn().unwrap();
        let (mut reader, _writer) = child_halves(child).unwrap();
        assert_eq!(
            reader.read_line().await.unwrap().as_deref(),
            Some(r#"{"ok":true}"#)
        );
    }

    #[tokio::test]
    async fn dropping_a_child_writer_runs_cleanup_and_kills_the_child() {
        let mut command = tokio::process::Command::new("sleep");
        command
            .arg("30")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let child = command.spawn().unwrap();
        let cleaned = Arc::new(AtomicBool::new(false));
        let cleaned_flag = cleaned.clone();
        let (reader, writer) = child_halves_with_cleanup(
            child,
            Some(Box::new(move || cleaned_flag.store(true, Ordering::SeqCst))),
        )
        .unwrap();
        drop(reader);
        drop(writer);
        assert!(cleaned.load(Ordering::SeqCst));
    }
}
