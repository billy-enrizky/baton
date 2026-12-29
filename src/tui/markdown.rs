//! Small Markdown renderer for assistant text. It deliberately covers the
//! shapes coding agents emit most often: level-aware headings, task and nested
//! lists, blockquotes, fenced code with a small syntax highlighter, inline
//! code, bold, italic, strikethrough, tables, and links. Unknown syntax stays
//! literal.

use super::COLORS;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::path::Path;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use wezterm_bidi::{
    bidi_class_for_char, BidiClass, BidiContext, Direction, ParagraphDirectionHint,
};

/// The SGR state active at one point in a line. A reset clears every field,
/// matching how a shell paints its own output.
#[derive(Clone, Copy, Default, PartialEq)]
struct SgrStyle {
    fg: Option<Color>,
    bg: Option<Color>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    reverse: bool,
}

impl SgrStyle {
    fn apply(self, base: Style) -> Style {
        let mut style = base;
        if let Some(fg) = self.fg {
            style = style.fg(fg);
        }
        if let Some(bg) = self.bg {
            style = style.bg(bg);
        }
        if self.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.dim {
            style = style.add_modifier(Modifier::DIM);
        }
        if self.italic {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if self.underline {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        if self.reverse {
            style = style.add_modifier(Modifier::REVERSED);
        }
        style
    }

    fn update(&mut self, params: &str) {
        let values = params
            .split(';')
            .map(|value| value.parse::<u16>().ok())
            .collect::<Vec<_>>();
        if values.is_empty() || values[0].is_none() {
            *self = Self::default();
            return;
        }
        let mut index = 0;
        while index < values.len() {
            let Some(value) = values[index] else {
                index += 1;
                continue;
            };
            match value {
                0 => *self = Self::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                3 => self.italic = true,
                4 => self.underline = true,
                7 => self.reverse = true,
                22 => {
                    self.bold = false;
                    self.dim = false;
                }
                23 => self.italic = false,
                24 => self.underline = false,
                27 => self.reverse = false,
                30..=37 => self.fg = Some(basic_color(value - 30)),
                39 => self.fg = None,
                40..=47 => self.bg = Some(basic_color(value - 40)),
                49 => self.bg = None,
                90..=97 => self.fg = Some(bright_color(value - 90)),
                100..=107 => self.bg = Some(bright_color(value - 100)),
                38 | 48 => {
                    let color = match values.get(index + 1).copied().flatten() {
                        Some(5) => values
                            .get(index + 2)
                            .copied()
                            .flatten()
                            .map(|value| Color::Indexed(value.min(255) as u8)),
                        Some(2) => {
                            let channels = values
                                .get(index + 2..index + 5)
                                .unwrap_or_default()
                                .iter()
                                .map(|value| value.unwrap_or(0).min(255) as u8)
                                .collect::<Vec<_>>();
                            (channels.len() == 3)
                                .then(|| Color::Rgb(channels[0], channels[1], channels[2]))
                        }
                        _ => None,
                    };
                    let advance = match values.get(index + 1).copied().flatten() {
                        Some(5) => 2,
                        Some(2) => 4,
                        _ => 0,
                    };
                    if let Some(color) = color {
                        if value == 38 {
                            self.fg = Some(color);
                        } else {
                            self.bg = Some(color);
                        }
                    }
                    index += advance;
                }
                _ => {}
            }
            index += 1;
        }
    }
}

fn basic_color(index: u16) -> Color {
    match index {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        _ => Color::Gray,
    }
}

fn bright_color(index: u16) -> Color {
    match index {
        0 => Color::DarkGray,
        1 => Color::LightRed,
        2 => Color::LightGreen,
        3 => Color::LightYellow,
        4 => Color::LightBlue,
        5 => Color::LightMagenta,
        6 => Color::LightCyan,
        _ => Color::White,
    }
}

/// The next SGR sequence that ends at `end`. The sanitizer only lets complete
/// styling sequences through, so scanning to the first `m` is safe here.
fn sgr_at(text: &str) -> Option<(usize, &str, usize)> {
    let start = text.find('\u{1b}')?;
    let params = text.get(start + 1..)?.strip_prefix('[')?;
    let end = params.find('m')?;
    let params = &params[..end];
    if !params
        .chars()
        .all(|ch| ch.is_ascii_digit() || ch == ';' || ch == ':')
    {
        return None;
    }
    Some((start, params, start + 3 + end))
}

/// Splits a line into the runs each SGR style covers, starting from the style
/// an earlier line left active. Returns the ending style too, so color persists
/// across lines until a reset, as it does in a terminal.
fn sgr_segments(line: &str, start: SgrStyle) -> Option<(Vec<(SgrStyle, String)>, SgrStyle)> {
    if !line.contains('\u{1b}') {
        return None;
    }
    let mut segments = Vec::new();
    let mut style = start;
    let mut rest = line;
    let mut saw_sgr = false;
    loop {
        match sgr_at(rest) {
            Some((start, params, end)) => {
                if start > 0 {
                    segments.push((style, rest[..start].to_string()));
                }
                style.update(params);
                rest = &rest[end..];
                saw_sgr = true;
            }
            None => {
                if !rest.is_empty() {
                    segments.push((style, rest.to_string()));
                }
                break;
            }
        }
    }
    saw_sgr.then_some((segments, style))
}

/// The line with its SGR sequences removed, for block-shape tests.
fn strip_sgr(line: &str) -> Option<String> {
    if !line.contains('\u{1b}') {
        return None;
    }
    let mut output = String::new();
    let mut rest = line;
    while let Some((start, _, end)) = sgr_at(rest) {
        output.push_str(&rest[..start]);
        rest = &rest[end..];
    }
    output.push_str(rest);
    Some(output)
}

fn code_style() -> Style {
    Style::default().fg(COLORS.text).bg(COLORS.code_bg)
}

fn inline_code_style() -> Style {
    Style::default().fg(COLORS.secondary).bg(COLORS.code_bg)
}

fn code_token_style(color: Color) -> Style {
    code_style().fg(color)
}

fn flush_text(spans: &mut Vec<Span<'static>>, text: &mut String, style: &mut Option<Style>) {
    if !text.is_empty() {
        spans.push(Span::styled(
            std::mem::take(text),
            style.unwrap_or_default(),
        ));
    }
    *style = None;
}

/// One run of styled text that shares a whitespace boundary. Adjacent spans
/// with different styles stay in the same word so a bold word is never split
/// from its plain suffix.
struct Word {
    spans: Vec<Span<'static>>,
    is_space: bool,
    width: usize,
}

impl Word {
    fn new(is_space: bool) -> Self {
        Self {
            spans: Vec::new(),
            is_space,
            width: 0,
        }
    }

    fn push(&mut self, character: char, style: Style) {
        self.width += UnicodeWidthChar::width(character).unwrap_or(0);
        if let Some(last) = self.spans.last_mut() {
            if last.style == style {
                last.content.to_mut().push(character);
                return;
            }
        }
        self.spans.push(Span::styled(character.to_string(), style));
    }

    fn from_spans(spans: Vec<Span<'static>>, is_space: bool) -> Self {
        let width = spans.iter().map(|span| span.content.width()).sum::<usize>();
        Self {
            spans,
            is_space,
            width,
        }
    }
}

/// Splits styled spans at whitespace boundaries. A word may contain several
/// spans when its inline style changes, such as `**bold**suffix`.
fn split_words(spans: Vec<Span<'static>>) -> Vec<Word> {
    let mut words = Vec::new();
    let mut current: Option<Word> = None;
    for span in spans {
        let style = span.style;
        for character in span.content.chars() {
            let is_space = character.is_whitespace();
            if current
                .as_ref()
                .is_some_and(|word| word.is_space != is_space)
            {
                words.push(current.take().expect("a current word"));
            }
            let word = current.get_or_insert_with(|| Word::new(is_space));
            word.push(character, style);
        }
    }
    if let Some(word) = current {
        words.push(word);
    }
    words
}

/// Takes a prefix whose display width is at most `max_width`. A wide glyph is
/// never split across two rows.
pub(super) fn take_prefix_by_width(
    spans: &[Span<'static>],
    max_width: usize,
) -> (Vec<Span<'static>>, Vec<Span<'static>>, usize) {
    let mut prefix = Vec::new();
    let mut suffix = Vec::new();
    let mut used = 0usize;
    let mut taking = true;
    for span in spans {
        let mut taken = String::new();
        let mut rest = String::new();
        for character in span.content.chars() {
            let width = UnicodeWidthChar::width(character).unwrap_or(0);
            if taking && used + width <= max_width {
                taken.push(character);
                used += width;
            } else {
                taking = false;
                rest.push(character);
            }
        }
        if !taken.is_empty() {
            prefix.push(Span::styled(taken, span.style));
        }
        if !rest.is_empty() {
            suffix.push(Span::styled(rest, span.style));
        }
    }
    (prefix, suffix, used)
}

/// Splits one over-wide word into a prefix that fits and the remainder.
fn split_word(word: Word, max_width: usize) -> (Word, Option<Word>) {
    if word.width <= max_width {
        return (word, None);
    }
    let (prefix, suffix, used) = take_prefix_by_width(&word.spans, max_width.max(1));
    if used == 0 {
        // A glyph wider than the row still has to make progress.
        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        let mut first = true;
        for span in word.spans {
            for character in span.content.chars() {
                if first {
                    prefix.push(Span::styled(character.to_string(), span.style));
                    first = false;
                } else {
                    suffix.push(Span::styled(character.to_string(), span.style));
                }
            }
        }
        return (
            Word::from_spans(prefix, false),
            (!suffix.is_empty()).then(|| Word::from_spans(suffix, false)),
        );
    }
    (
        Word::from_spans(prefix, false),
        (!suffix.is_empty()).then(|| Word::from_spans(suffix, false)),
    )
}

fn split_leading_whitespace(spans: Vec<Span<'static>>) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let mut leading = Vec::new();
    let mut body = Vec::new();
    let mut taking = true;
    for span in spans {
        let mut lead = String::new();
        let mut rest = String::new();
        for character in span.content.chars() {
            if taking && character.is_whitespace() {
                lead.push(character);
            } else {
                taking = false;
                rest.push(character);
            }
        }
        if !lead.is_empty() {
            leading.push(Span::styled(lead, span.style));
        }
        if !rest.is_empty() {
            body.push(Span::styled(rest, span.style));
        }
    }
    (leading, body)
}

fn words_to_line(words: Vec<Word>, indent: usize, prefix: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = prefix;
    if indent > 0 {
        spans.push(Span::raw(" ".repeat(indent)));
    }
    for word in words {
        spans.extend(word.spans);
    }
    Line::from(spans)
}

/// Terminals that leave visual ordering to the application. An explicit
/// `BATON_BIDI` value wins; otherwise only known LTR-only terminals get the
/// application pass, so a terminal with native bidi is never reordered twice.
fn bidi_layout_for(
    override_value: Option<&str>,
    windows_terminal: Option<&str>,
    term_program: Option<&str>,
    term: Option<&str>,
) -> bool {
    if let Some(value) = override_value
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if ["0", "false", "off"]
            .iter()
            .any(|off| value.eq_ignore_ascii_case(off))
        {
            return false;
        }
        if ["1", "true", "on"]
            .iter()
            .any(|on| value.eq_ignore_ascii_case(on))
        {
            return true;
        }
    }
    if windows_terminal.is_some_and(|value| !value.is_empty()) {
        return true;
    }
    if term_program.is_some_and(|value| {
        value.eq_ignore_ascii_case("ghostty") || value.eq_ignore_ascii_case("alacritty")
    }) {
        return true;
    }
    term.is_some_and(|value| value.eq_ignore_ascii_case("alacritty"))
}

fn bidi_layout_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        bidi_layout_for(
            std::env::var("BATON_BIDI").ok().as_deref(),
            std::env::var("WT_SESSION").ok().as_deref(),
            std::env::var("TERM_PROGRAM").ok().as_deref(),
            std::env::var("TERM").ok().as_deref(),
        )
    })
}

fn bidi_control(character: char) -> bool {
    matches!(
        character as u32,
        0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
    )
}

fn rtl_character(character: char) -> bool {
    matches!(
        bidi_class_for_char(character),
        BidiClass::RightToLeft | BidiClass::ArabicLetter
    )
}

fn mirrored_character(character: char) -> char {
    match character {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        _ => character,
    }
}

/// Marks the characters of a URL token so bidi resolution treats it as one
/// left-to-right literal and never moves it across shell or sentence marks.
fn url_mask(chars: &[char]) -> Vec<bool> {
    const SCHEMES: [&str; 3] = ["https://", "http://", "www."];
    let mut mask = vec![false; chars.len()];
    let mut index = 0usize;
    while index < chars.len() {
        let scheme = SCHEMES.iter().find_map(|scheme| {
            let token = scheme.chars().collect::<Vec<_>>();
            let end = index + token.len();
            let boundary = index == 0 || !chars[index - 1].is_alphanumeric();
            (boundary && end <= chars.len() && chars[index..end] == token[..])
                .then_some(token.len())
        });
        let Some(scheme_len) = scheme else {
            index += 1;
            continue;
        };
        let mut end = index + scheme_len;
        let mut parentheses = 0usize;
        while end < chars.len() {
            let character = chars[end];
            if character.is_whitespace() || matches!(character, ']' | '}' | '>' | '"' | '\'') {
                break;
            }
            match character {
                '(' => parentheses += 1,
                ')' if parentheses == 0 => break,
                ')' => parentheses -= 1,
                _ => {}
            }
            end += 1;
        }
        while end > index + scheme_len
            && matches!(chars[end - 1], '.' | ',' | ';' | ':' | '!' | '?')
        {
            end -= 1;
        }
        for slot in &mut mask[index..end] {
            *slot = true;
        }
        index = end.max(index + 1);
    }
    mask
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum CopyJoin {
    /// Starts a new block in the rendered text stream.
    #[default]
    Block,
    /// Continues the previous block across a whitespace wrap.
    Space,
    /// Continues the previous block across a mid-word wrap.
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CopyLine {
    pub logical: String,
    /// Maps each displayed character index to its source index in `logical`.
    /// `None` means the visual order matches the logical order.
    pub visual_to_logical: Option<Vec<usize>>,
    /// How this row joins the previous row when reconstructing rendered text.
    pub join: CopyJoin,
    /// Leading characters added by layout or block chrome, excluded from the
    /// rendered text stream.
    pub prefix: usize,
    /// Layout chrome, such as a code header or table border, with no text.
    pub chrome: bool,
    /// A rendered table row: cell padding runs collapse to one space when
    /// reconstructing rendered text.
    pub table: bool,
}

impl CopyLine {
    pub(super) fn identity(logical: String) -> Self {
        Self::with_layout(logical, CopyJoin::Block, 0)
    }

    pub(super) fn with_layout(logical: String, join: CopyJoin, prefix: usize) -> Self {
        Self {
            logical,
            visual_to_logical: None,
            join,
            prefix,
            chrome: false,
            table: false,
        }
    }

    pub(super) fn chrome(logical: String) -> Self {
        Self {
            logical,
            visual_to_logical: None,
            join: CopyJoin::Block,
            prefix: 0,
            chrome: true,
            table: false,
        }
    }

    pub(super) fn indented(&self, spaces: usize) -> Self {
        if spaces == 0 {
            return self.clone();
        }
        let prefix = " ".repeat(spaces);
        let mut logical = String::with_capacity(prefix.len() + self.logical.len());
        logical.push_str(&prefix);
        logical.push_str(&self.logical);
        let visual_to_logical = self.visual_to_logical.as_ref().map(|map| {
            let mut shifted = Vec::with_capacity(map.len() + spaces);
            shifted.extend(0..spaces);
            shifted.extend(map.iter().map(|index| index + spaces));
            shifted
        });
        Self {
            logical,
            visual_to_logical,
            join: self.join,
            prefix: self.prefix + spaces,
            chrome: self.chrome,
            table: self.table,
        }
    }

    pub(super) fn selected(&self, from: usize, to: usize) -> String {
        let chars = self.logical.chars().collect::<Vec<_>>();
        let from = from.min(chars.len());
        let to = to.min(chars.len());
        if to <= from {
            return String::new();
        }
        match &self.visual_to_logical {
            None => chars[from..to].iter().collect(),
            Some(map) => {
                let from = from.min(map.len());
                let to = to.min(map.len());
                let mut indices = map
                    .get(from..to)
                    .unwrap_or_default()
                    .iter()
                    .copied()
                    .filter(|index| *index < chars.len())
                    .collect::<Vec<_>>();
                indices.sort_unstable();
                indices.dedup();
                indices.into_iter().map(|index| chars[index]).collect()
            }
        }
    }
}

#[derive(Debug, Clone)]
struct RenderedLine {
    line: Line<'static>,
    copy: CopyLine,
}

impl RenderedLine {
    fn identity(line: Line<'static>) -> Self {
        let logical = spans_plain_text(&line.spans);
        Self {
            line,
            copy: CopyLine::identity(logical),
        }
    }

    fn chrome(line: Line<'static>) -> Self {
        let logical = spans_plain_text(&line.spans);
        Self {
            line,
            copy: CopyLine::chrome(logical),
        }
    }

    fn with_layout(line: Line<'static>, join: CopyJoin, prefix: usize) -> Self {
        let logical = spans_plain_text(&line.spans);
        Self {
            line,
            copy: CopyLine::with_layout(logical, join, prefix),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct RenderedDocument {
    pub lines: Vec<Line<'static>>,
    pub copy: Vec<CopyLine>,
}

fn spans_plain_text(spans: &[Span<'_>]) -> String {
    spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>()
}

fn push_styled_char(spans: &mut Vec<Span<'static>>, character: char, style: Style) {
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            last.content.to_mut().push(character);
            return;
        }
    }
    spans.push(Span::styled(character.to_string(), style));
}

/// Splits a wrapped row at its synthetic prefix or hanging indent, in display
/// cells, so a list bullet or heading marker never moves to the right.
fn split_at_width(
    spans: Vec<Span<'static>>,
    width: usize,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    if width == 0 {
        return (Vec::new(), spans);
    }
    let mut prefix = Vec::new();
    let mut content = Vec::new();
    let mut used = 0usize;
    let mut taking_content = false;
    for span in spans {
        if taking_content {
            content.push(span);
            continue;
        }
        let mut head = String::new();
        let mut tail = String::new();
        for grapheme in span.content.graphemes(true) {
            let cells = UnicodeWidthStr::width(grapheme);
            if !taking_content && used + cells <= width {
                used += cells;
                head.push_str(grapheme);
            } else {
                taking_content = true;
                tail.push_str(grapheme);
            }
        }
        if !head.is_empty() {
            prefix.push(Span::styled(head, span.style));
        }
        if !tail.is_empty() {
            content.push(Span::styled(tail, span.style));
        }
    }
    (prefix, content)
}

struct BidiParagraph {
    context: BidiContext,
    chars: Vec<char>,
}

impl BidiParagraph {
    fn resolve(spans: &[Span<'static>]) -> Option<Self> {
        let mut has_rtl = false;
        let mut has_control = false;
        for span in spans {
            for character in span.content.chars() {
                if bidi_control(character) {
                    has_control = true;
                    break;
                }
                if rtl_character(character) {
                    has_rtl = true;
                }
            }
            if has_control {
                break;
            }
        }
        if !has_rtl || has_control {
            return None;
        }
        let chars = spans
            .iter()
            .flat_map(|span| span.content.chars())
            .collect::<Vec<_>>();
        let code_mask = spans
            .iter()
            .flat_map(|span| {
                let is_code = span.style.bg == Some(COLORS.code_bg);
                std::iter::repeat_n(is_code, span.content.chars().count())
            })
            .collect::<Vec<_>>();
        let masked_urls = url_mask(&chars);
        let classes = chars
            .iter()
            .enumerate()
            .map(|(index, character)| {
                if code_mask[index] || masked_urls[index] {
                    'a'
                } else {
                    *character
                }
            })
            .collect::<Vec<_>>();
        let mut context = BidiContext::new();
        context.set_reorder_non_spacing_marks(true);
        context.resolve_paragraph(&classes, ParagraphDirectionHint::AutoLeftToRight);
        Some(Self { context, chars })
    }
}

fn locate_row_chars(paragraph: &[char], row: &[char], cursor: &mut usize) -> Option<Vec<usize>> {
    if row.is_empty() {
        return Some(Vec::new());
    }
    let start = *cursor;
    if start <= paragraph.len() && row.len() <= paragraph.len().saturating_sub(start) {
        if let Some(offset) = paragraph[start..]
            .windows(row.len())
            .position(|window| window == row)
        {
            if paragraph[start..start + offset]
                .iter()
                .all(|character| character.is_whitespace())
            {
                let found = start + offset;
                *cursor = found + row.len();
                return Some((found..found + row.len()).collect());
            }
        }
    }
    let mut indices = Vec::with_capacity(row.len());
    let mut position = start;
    for character in row {
        while position < paragraph.len() && paragraph[position] != *character {
            if !paragraph[position].is_whitespace() {
                return None;
            }
            position += 1;
        }
        if position >= paragraph.len() {
            return None;
        }
        indices.push(position);
        position += 1;
    }
    *cursor = position;
    Some(indices)
}

fn reorder_bidi_row(
    prefix: Vec<Span<'static>>,
    content: Vec<Span<'static>>,
    paragraph: &BidiParagraph,
    globals: &[usize],
    original: Line<'static>,
    join: CopyJoin,
    copy_prefix: usize,
) -> RenderedLine {
    let content_items = content
        .iter()
        .flat_map(|span| {
            span.content
                .chars()
                .map(|character| (character, span.style))
        })
        .collect::<Vec<_>>();
    if content_items.len() != globals.len() {
        return RenderedLine::with_layout(original, join, copy_prefix);
    }
    let prefix_text = spans_plain_text(&prefix);
    let prefix_chars = prefix_text.chars().count();
    let content_text = content_items
        .iter()
        .map(|(character, _)| *character)
        .collect::<String>();
    let logical = format!("{prefix_text}{content_text}");
    if content_items.is_empty() {
        return RenderedLine {
            line: original,
            copy: CopyLine {
                logical,
                visual_to_logical: None,
                join,
                prefix: copy_prefix,
                chrome: false,
                table: false,
            },
        };
    }
    let range_start = globals[0];
    let range_end = globals[globals.len() - 1] + 1;
    if globals.windows(2).any(|pair| pair[0] >= pair[1]) || range_end > paragraph.chars.len() {
        return RenderedLine::with_layout(original, join, copy_prefix);
    }
    let (levels, order) = paragraph.context.reorder_line(range_start..range_end);
    let mut lookup = vec![None; range_end - range_start];
    for (local, global) in globals.iter().enumerate() {
        lookup[*global - range_start] = Some(local);
    }
    let mut visual_content = Vec::new();
    let mut visual_map = (0..prefix_chars).collect::<Vec<_>>();
    let mut seen = vec![false; content_items.len()];
    for global in order {
        let Some(local) = global
            .checked_sub(range_start)
            .and_then(|index| lookup.get(index).copied().flatten())
        else {
            continue;
        };
        if seen[local] {
            return RenderedLine::with_layout(original, join, copy_prefix);
        }
        seen[local] = true;
        let (character, style) = content_items[local];
        let level = levels[global - range_start];
        let character = if level.direction() == Direction::RightToLeft {
            mirrored_character(character)
        } else {
            character
        };
        push_styled_char(&mut visual_content, character, style);
        visual_map.push(prefix_chars + local);
    }
    if seen.iter().any(|value| !*value) {
        return RenderedLine::with_layout(original, join, copy_prefix);
    }
    let visual_content_text = spans_plain_text(&visual_content);
    let visual_to_logical = (visual_content_text != content_text).then_some(visual_map);
    let mut spans = prefix;
    spans.extend(visual_content);
    let mut line = Line::from(spans);
    line.style = original.style;
    line.alignment = original.alignment;
    RenderedLine {
        line,
        copy: CopyLine {
            logical,
            visual_to_logical,
            join,
            prefix: copy_prefix,
            chrome: false,
            table: false,
        },
    }
}

fn wrap_prose(
    spans: Vec<Span<'static>>,
    width: usize,
    indent: usize,
    bidi: bool,
    first_row_prefix: usize,
) -> Vec<RenderedLine> {
    let paragraph = if bidi
        && spans
            .iter()
            .any(|span| span.content.chars().any(rtl_character))
    {
        let (_, content) = split_at_width(spans.clone(), indent);
        BidiParagraph::resolve(&content)
    } else {
        None
    };
    let rows = wrap_spans_with_indent_info(spans, width, indent);
    let Some(paragraph) = paragraph else {
        return rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let prefix = if index == 0 { first_row_prefix } else { indent };
                RenderedLine::with_layout(row.line, row.join, prefix)
            })
            .collect();
    };
    let mut cursor = 0usize;
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let original = row.line.clone();
            let (prefix, content) = split_at_width(row.line.spans, indent);
            let row_chars = content
                .iter()
                .flat_map(|span| span.content.chars())
                .collect::<Vec<_>>();
            let copy_prefix = if index == 0 { first_row_prefix } else { indent };
            let Some(globals) = locate_row_chars(&paragraph.chars, &row_chars, &mut cursor) else {
                return RenderedLine::with_layout(original, row.join, copy_prefix);
            };
            reorder_bidi_row(
                prefix,
                content,
                &paragraph,
                &globals,
                original,
                row.join,
                copy_prefix,
            )
        })
        .collect()
}

fn wrap_plain_prose(spans: Vec<Span<'static>>, width: usize, bidi: bool) -> Vec<RenderedLine> {
    wrap_prose(spans, width, 0, bidi, 0)
}

struct WrappedRow {
    line: Line<'static>,
    join: CopyJoin,
}

/// Wraps prose at whitespace boundaries and carries `subsequent_indent`
/// columns on every row after the first. A token wider than the row breaks
/// only when it cannot fit anywhere else.
pub(super) fn wrap_spans_with_indent(
    spans: Vec<Span<'static>>,
    width: usize,
    subsequent_indent: usize,
) -> Vec<Line<'static>> {
    wrap_spans_with_indent_info(spans, width, subsequent_indent)
        .into_iter()
        .map(|row| row.line)
        .collect()
}

fn wrap_spans_with_indent_info(
    spans: Vec<Span<'static>>,
    width: usize,
    subsequent_indent: usize,
) -> Vec<WrappedRow> {
    let width = width.max(1);
    let indent = subsequent_indent.min(width.saturating_sub(1));
    let (leading, body) = split_leading_whitespace(spans);
    let leading_raw_width = leading
        .iter()
        .map(|span| span.content.width())
        .sum::<usize>();
    let leading_width = leading_raw_width.min(width.saturating_sub(1));
    let leading = if leading_raw_width > leading_width {
        take_prefix_by_width(&leading, leading_width).0
    } else {
        leading
    };
    let first_limit = width.saturating_sub(leading_width).max(1);
    let mut rows: Vec<(Vec<Word>, CopyJoin)> = Vec::new();
    let mut next_join = CopyJoin::Block;
    let mut current: Vec<Word> = Vec::new();
    let mut current_width = 0usize;
    let mut pending_space: Option<Word> = None;

    for word in split_words(body) {
        if word.is_space {
            if !current.is_empty() {
                pending_space = Some(word);
            }
            continue;
        }
        let space_width = pending_space.as_ref().map_or(0, |space| space.width);
        let mut row_limit = if rows.is_empty() {
            first_limit
        } else {
            width.saturating_sub(indent)
        };
        if !current.is_empty() && current_width + space_width + word.width > row_limit {
            rows.push((std::mem::take(&mut current), next_join));
            next_join = CopyJoin::Space;
            current_width = 0;
            pending_space = None;
            row_limit = if rows.is_empty() {
                first_limit
            } else {
                width.saturating_sub(indent)
            };
        }
        if current.is_empty() {
            let mut remaining = Some(word);
            while let Some(word) = remaining.take() {
                if word.width <= row_limit {
                    current_width = word.width;
                    current.push(word);
                    continue;
                }
                let (prefix, suffix) = split_word(word, row_limit);
                current.push(prefix);
                rows.push((std::mem::take(&mut current), next_join));
                next_join = CopyJoin::Direct;
                current_width = 0;
                remaining = suffix;
            }
            continue;
        }
        if let Some(space) = pending_space.take() {
            current_width += space.width;
            current.push(space);
        }
        current_width += word.width;
        current.push(word);
    }
    if !current.is_empty() {
        rows.push((current, next_join));
    }
    if rows.is_empty() {
        return vec![WrappedRow {
            line: Line::default(),
            join: CopyJoin::Block,
        }];
    }
    rows.into_iter()
        .enumerate()
        .map(|(index, (words, join))| WrappedRow {
            line: words_to_line(
                words,
                if index == 0 { 0 } else { indent },
                if index == 0 {
                    leading.clone()
                } else {
                    Vec::new()
                },
            ),
            join,
        })
        .collect()
}

/// Splits styled spans into rows no wider than `width` cells. This is the
/// code path: it keeps leading indentation and breaks at the exact boundary.
fn wrap_code_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_text = String::new();
    let mut current_style: Option<Style> = None;
    let mut used = 0usize;

    for span in spans {
        let style = span.style;
        for character in span.content.chars() {
            let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
            if used + character_width > width && used > 0 {
                flush_text(&mut current, &mut current_text, &mut current_style);
                lines.push(Line::from(std::mem::take(&mut current)));
                used = 0;
            }
            if current_style != Some(style) {
                flush_text(&mut current, &mut current_text, &mut current_style);
                current_style = Some(style);
            }
            current_text.push(character);
            used += character_width;
            if used >= width {
                flush_text(&mut current, &mut current_text, &mut current_style);
                lines.push(Line::from(std::mem::take(&mut current)));
                used = 0;
            }
        }
    }
    flush_text(&mut current, &mut current_text, &mut current_style);
    if !current.is_empty() || lines.is_empty() {
        lines.push(Line::from(current));
    }
    lines
}

fn push_plain(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if !text.is_empty() {
        spans.push(Span::styled(text.to_string(), style));
    }
}

fn inline_emphasis_end<'a>(rest: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let end = rest.find(marker)?;
    Some((&rest[..end], &rest[end + marker.len()..]))
}

fn preceded_by_word(previous: Option<char>) -> bool {
    previous.is_some_and(char::is_alphanumeric)
}

/// The index of the `]` that closes a link label, including nested brackets
/// and backslash escapes. The caller has already consumed the opening `[`.
fn link_label_end(after: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut escaped = false;
    for (index, character) in after.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        match character {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let next = after[index + character.len_utf8()..].chars().next();
                    return (next == Some('(')).then_some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// The index of the `)` that closes a link destination, including nested
/// parentheses and backslash escapes. The caller passes the text after `](`.
fn link_url_end(after: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (index, character) in after.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        match character {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(index),
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Renders one line of inline Markdown. Emphasis, strike, and link labels
/// recurse into this same parser, so a code span or an italic run inside bold
/// text keeps both styles instead of exposing its markers.
fn inline_spans(line: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = line;
    let mut previous: Option<char> = None;
    while !rest.is_empty() {
        let mut emphasized = false;
        for (marker, modifier) in [
            ("***", Modifier::BOLD | Modifier::ITALIC),
            ("___", Modifier::BOLD | Modifier::ITALIC),
            ("**", Modifier::BOLD),
            ("__", Modifier::BOLD),
        ] {
            if marker.starts_with('_') && (preceded_by_word(previous) || previous == Some('_')) {
                continue;
            }
            let Some(after) = rest.strip_prefix(marker) else {
                continue;
            };
            let Some((inner, tail)) = inline_emphasis_end(after, marker) else {
                continue;
            };
            if inner.is_empty() {
                continue;
            }
            push_plain(&mut spans, &plain, base);
            plain.clear();
            spans.extend(inline_spans(inner, base.add_modifier(modifier)));
            rest = tail;
            previous = marker.chars().last();
            emphasized = true;
            break;
        }
        if emphasized {
            continue;
        }
        if let Some(after) = rest.strip_prefix("~~") {
            if let Some((inner, tail)) = inline_emphasis_end(after, "~~") {
                if !inner.is_empty() {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    let style = base.fg(COLORS.muted).add_modifier(Modifier::CROSSED_OUT);
                    spans.extend(inline_spans(inner, style));
                    rest = tail;
                    previous = Some('~');
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                push_plain(&mut spans, &plain, base);
                plain.clear();
                push_plain(&mut spans, &after[..end], inline_code_style());
                rest = &after[end + 1..];
                previous = Some('`');
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('[') {
            if let Some(label_end) = link_label_end(after) {
                let url_start = label_end + 2;
                if let Some(url_end) = link_url_end(&after[url_start..]) {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    let label = &after[..label_end];
                    let url = &after[url_start..url_start + url_end];
                    let style = base.fg(COLORS.secondary).add_modifier(Modifier::UNDERLINED);
                    spans.extend(inline_spans(label, style).into_iter().map(|mut span| {
                        span.style = span.style.add_modifier(Modifier::UNDERLINED);
                        span
                    }));
                    if label != url {
                        push_plain(&mut spans, &format!(" ({url})"), base.fg(COLORS.muted));
                    }
                    rest = &after[url_start + url_end + 1..];
                    previous = Some(')');
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('*') {
            if let Some(end) = after.find('*') {
                let inner = &after[..end];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                    && !inner.starts_with('*')
                    && !preceded_by_word(previous)
                {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    spans.extend(inline_spans(inner, base.add_modifier(Modifier::ITALIC)));
                    rest = &after[end + 1..];
                    previous = Some('*');
                    continue;
                }
            }
        }
        if rest.starts_with('<') {
            if let Some(end) = rest.find('>') {
                let inner = &rest[1..end];
                if inner.starts_with("http://") || inner.starts_with("https://") {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    push_plain(
                        &mut spans,
                        inner,
                        base.fg(COLORS.secondary).add_modifier(Modifier::UNDERLINED),
                    );
                    rest = &rest[end + 1..];
                    previous = Some('>');
                    continue;
                }
            }
        }
        if rest.starts_with("http://") || rest.starts_with("https://") {
            let word_boundary = previous.is_none_or(|character| !character.is_alphanumeric());
            if word_boundary {
                let scheme_len = if rest.starts_with("https://") { 8 } else { 7 };
                let mut end = rest
                    .find(|character: char| {
                        character.is_whitespace() || ")]}>\"'".contains(character)
                    })
                    .unwrap_or(rest.len());
                while end > scheme_len
                    && matches!(rest.as_bytes()[end - 1], b'.' | b',' | b';' | b':')
                {
                    end -= 1;
                }
                if end > scheme_len {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    push_plain(
                        &mut spans,
                        &rest[..end],
                        base.fg(COLORS.secondary).add_modifier(Modifier::UNDERLINED),
                    );
                    previous = rest[..end].chars().last();
                    rest = &rest[end..];
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('_') {
            if let Some(end) = after.find('_') {
                let inner = &after[..end];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                    && !inner.starts_with('_')
                    && !preceded_by_word(previous)
                    && previous != Some('_')
                {
                    push_plain(&mut spans, &plain, base);
                    plain.clear();
                    spans.extend(inline_spans(inner, base.add_modifier(Modifier::ITALIC)));
                    rest = &after[end + 1..];
                    previous = Some('_');
                    continue;
                }
            }
        }
        let character = rest.chars().next().expect("non-empty rest");
        plain.push(character);
        rest = &rest[character.len_utf8()..];
        previous = Some(character);
    }
    push_plain(&mut spans, &plain, base);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = trimmed.get(level..)?;
    let mut content = rest.strip_prefix(' ')?.trim_end();
    let without_closing = content.trim_end_matches('#');
    if without_closing.ends_with(' ') {
        content = without_closing.trim_end();
    }
    (!content.is_empty()).then_some((level, content))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Ordered,
    Todo(bool),
}

struct ListPrefix<'a> {
    prefix: String,
    depth: usize,
    kind: ListKind,
    content: &'a str,
}

fn list_depth(indent: &str) -> usize {
    let columns = indent
        .chars()
        .map(|character| if character == '\t' { 4 } else { 1 })
        .sum::<usize>();
    columns / 2
}

fn list_prefix(line: &str) -> Option<ListPrefix<'_>> {
    let indent_len = line.len() - line.trim_start().len();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    let depth = list_depth(indent);
    for marker in ["- ", "* ", "+ "] {
        if let Some(content) = rest.strip_prefix(marker) {
            if let Some(task) = content.strip_prefix("[ ] ") {
                return Some(ListPrefix {
                    prefix: format!("{indent}☐ "),
                    depth,
                    kind: ListKind::Todo(false),
                    content: task,
                });
            }
            if let Some(task) = content
                .strip_prefix("[x] ")
                .or_else(|| content.strip_prefix("[X] "))
            {
                return Some(ListPrefix {
                    prefix: format!("{indent}☑ "),
                    depth,
                    kind: ListKind::Todo(true),
                    content: task,
                });
            }
            let bullet = match depth {
                0 => '•',
                1 => '◦',
                _ => '▪',
            };
            return Some(ListPrefix {
                prefix: format!("{indent}{bullet} "),
                depth,
                kind: ListKind::Bullet,
                content,
            });
        }
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        if let Some(content) = rest
            .get(digits..)
            .and_then(|tail| tail.strip_prefix(". ").or_else(|| tail.strip_prefix(") ")))
        {
            return Some(ListPrefix {
                prefix: format!("{indent}{}. ", &rest[..digits]),
                depth,
                kind: ListKind::Ordered,
                content,
            });
        }
    }
    None
}

fn fenced_code_language(line: &str) -> Option<Option<&str>> {
    let trimmed = line.trim_start();
    let rest = trimmed
        .strip_prefix("```")
        .or_else(|| trimmed.strip_prefix("~~~"))?;
    let language = rest.split_whitespace().next().unwrap_or_default();
    Some((!language.is_empty()).then_some(language))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeLanguage {
    Rust,
    JavaScript,
    TypeScript,
    Python,
    Shell,
    Json,
    Toml,
    Yaml,
    Diff,
    Other,
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];
const JS_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "async", "await", "break", "class", "continue", "def", "del", "elif", "else",
    "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while", "with",
    "yield",
];
const SHELL_KEYWORDS: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
    "local", "readonly", "return", "then", "until", "while",
];
const JSON_KEYWORDS: &[&str] = &["false", "null", "true"];
const TOML_KEYWORDS: &[&str] = &["false", "true"];
const YAML_KEYWORDS: &[&str] = &["false", "null", "true"];

fn code_language(language: Option<&str>) -> CodeLanguage {
    match language
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" | "rust" => CodeLanguage::Rust,
        "js" | "javascript" | "jsx" => CodeLanguage::JavaScript,
        "ts" | "typescript" | "tsx" => CodeLanguage::TypeScript,
        "py" | "python" => CodeLanguage::Python,
        "sh" | "bash" | "zsh" | "shell" | "console" => CodeLanguage::Shell,
        "json" | "jsonc" => CodeLanguage::Json,
        "toml" => CodeLanguage::Toml,
        "yaml" | "yml" => CodeLanguage::Yaml,
        "diff" | "patch" => CodeLanguage::Diff,
        _ => CodeLanguage::Other,
    }
}

fn code_comment(language: CodeLanguage) -> Option<&'static str> {
    match language {
        CodeLanguage::Rust | CodeLanguage::JavaScript | CodeLanguage::TypeScript => Some("//"),
        CodeLanguage::Python | CodeLanguage::Shell | CodeLanguage::Toml | CodeLanguage::Yaml => {
            Some("#")
        }
        _ => None,
    }
}

fn code_keywords(language: CodeLanguage) -> &'static [&'static str] {
    match language {
        CodeLanguage::Rust => RUST_KEYWORDS,
        CodeLanguage::JavaScript | CodeLanguage::TypeScript => JS_KEYWORDS,
        CodeLanguage::Python => PYTHON_KEYWORDS,
        CodeLanguage::Shell => SHELL_KEYWORDS,
        CodeLanguage::Json => JSON_KEYWORDS,
        CodeLanguage::Toml => TOML_KEYWORDS,
        CodeLanguage::Yaml => YAML_KEYWORDS,
        _ => &[],
    }
}

fn is_code_word_start(character: char) -> bool {
    character.is_alphabetic() || character == '_'
}

fn is_code_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn flush_code_text(spans: &mut Vec<Span<'static>>, text: &mut String) {
    if !text.is_empty() {
        spans.push(Span::styled(std::mem::take(text), code_style()));
    }
}

fn quoted_code_end(chars: &[char], start: usize, quote: char) -> usize {
    let mut index = start + 1;
    while index < chars.len() {
        if chars[index] == '\\' {
            index = (index + 2).min(chars.len());
            continue;
        }
        if chars[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    chars.len()
}

fn highlight_diff_line(line: &str) -> Vec<Span<'static>> {
    let style = if line.starts_with("+++") || line.starts_with("---") {
        code_token_style(COLORS.secondary).add_modifier(Modifier::BOLD)
    } else if line.starts_with("@@") {
        code_token_style(COLORS.accent)
    } else if line.starts_with('+') {
        code_token_style(COLORS.success)
    } else if line.starts_with('-') {
        code_token_style(COLORS.error)
    } else {
        code_style()
    };
    vec![Span::styled(line.to_string(), style)]
}

fn highlight_code_line(line: &str, language: CodeLanguage) -> Vec<Span<'static>> {
    if language == CodeLanguage::Diff {
        return highlight_diff_line(line);
    }
    if language == CodeLanguage::Shell {
        if let Some(command) = line.strip_prefix("$ ") {
            return vec![
                Span::styled(
                    "$ ",
                    code_token_style(COLORS.success).add_modifier(Modifier::BOLD),
                ),
                Span::styled(command.to_string(), code_style()),
            ];
        }
    }

    let chars: Vec<char> = line.chars().collect();
    let first_nonspace = chars
        .iter()
        .position(|character| !character.is_whitespace())
        .unwrap_or(0);
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if let Some(marker) = code_comment(language) {
            let marker: Vec<char> = marker.chars().collect();
            let comments_here = chars[index..].starts_with(&marker)
                && (marker[0] != '#' || index == 0 || chars[index - 1].is_whitespace());
            if comments_here {
                flush_code_text(&mut spans, &mut plain);
                spans.push(Span::styled(
                    chars[index..].iter().collect::<String>(),
                    code_token_style(COLORS.muted).add_modifier(Modifier::ITALIC),
                ));
                break;
            }
        }

        let character = chars[index];
        if matches!(character, '"' | '\'' | '`')
            && (character != '\'' || language != CodeLanguage::Rust)
        {
            flush_code_text(&mut spans, &mut plain);
            let end = quoted_code_end(&chars, index, character);
            spans.push(Span::styled(
                chars[index..end].iter().collect::<String>(),
                code_token_style(COLORS.success),
            ));
            index = end;
            continue;
        }

        if character.is_ascii_digit()
            && (index == 0 || !is_code_word(chars[index.saturating_sub(1)]))
        {
            flush_code_text(&mut spans, &mut plain);
            let start = index;
            index += 1;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric()
                    || matches!(chars[index], '.' | '_' | 'x' | 'X'))
            {
                index += 1;
            }
            spans.push(Span::styled(
                chars[start..index].iter().collect::<String>(),
                code_token_style(COLORS.warning),
            ));
            continue;
        }

        if is_code_word_start(character) {
            flush_code_text(&mut spans, &mut plain);
            let start = index;
            index += 1;
            while index < chars.len() && is_code_word(chars[index]) {
                index += 1;
            }
            let word = chars[start..index].iter().collect::<String>();
            let next = chars[index..]
                .iter()
                .find(|character| !character.is_whitespace())
                .copied();
            let style = if code_keywords(language).contains(&word.as_str()) {
                code_token_style(COLORS.secondary).add_modifier(Modifier::BOLD)
            } else if next == Some('(')
                || (language == CodeLanguage::Shell && start == first_nonspace)
            {
                code_token_style(COLORS.accent)
            } else if matches!(language, CodeLanguage::Rust | CodeLanguage::TypeScript)
                && word.chars().next().is_some_and(char::is_uppercase)
            {
                code_token_style(COLORS.secondary)
            } else if start == first_nonspace
                && ((language == CodeLanguage::Toml && next == Some('='))
                    || (language == CodeLanguage::Yaml && next == Some(':')))
            {
                code_token_style(COLORS.accent)
            } else {
                code_style()
            };
            spans.push(Span::styled(word, style));
            continue;
        }

        plain.push(character);
        index += 1;
    }
    flush_code_text(&mut spans, &mut plain);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), code_style()));
    }
    spans
}

/// Maps a project-relative file name to a highlighter language. The preview
/// uses this so a snapshot of code reads like the code transcript.
pub(crate) fn preview_language(path: &str) -> Option<&'static str> {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())?
        .to_ascii_lowercase();
    match extension.as_str() {
        "rs" => Some("rust"),
        "js" | "jsx" => Some("javascript"),
        "ts" | "tsx" => Some("typescript"),
        "py" => Some("python"),
        "sh" | "bash" | "zsh" => Some("shell"),
        "json" | "jsonc" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "diff" | "patch" => Some("diff"),
        _ => None,
    }
}

/// Highlights one preview line without the code-block background. The gutter
/// supplies the left edge; the preview should not paint a full-width band.
pub(crate) fn highlight_preview_line(line: &str, language: Option<&str>) -> Vec<Span<'static>> {
    let Some(language) = language else {
        return vec![Span::styled(
            line.to_string(),
            Style::default().fg(COLORS.text),
        )];
    };
    let mut spans = highlight_code_line(line, code_language(Some(language)));
    for span in &mut spans {
        span.style.bg = None;
    }
    spans
}

fn code_header_line(language: Option<&str>, width: usize) -> Line<'static> {
    let mut label = language
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("code");
    let label_width = width.saturating_sub(3);
    if label.chars().count() > label_width {
        label = &label[..label
            .char_indices()
            .nth(label_width)
            .map(|(index, _)| index)
            .unwrap_or(label.len())];
    }
    let badge = format!("{label} ");
    let used = 2 + badge.width();
    let mut spans = vec![
        Span::styled("  ", code_style()),
        Span::styled(
            badge,
            Style::default()
                .fg(COLORS.secondary)
                .bg(COLORS.code_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if used < width {
        spans.push(Span::styled(
            "─".repeat(width - used),
            Style::default().fg(COLORS.border).bg(COLORS.code_bg),
        ));
    }
    Line::from(spans)
}

fn code_body_lines(line: &str, language: CodeLanguage, width: usize) -> Vec<RenderedLine> {
    let expanded = line.replace('\t', "    ");
    code_lines_from_spans(highlight_code_line(&expanded, language), width)
}

/// SGR wins over the language highlighter because it is the color the harness
/// or command chose; the tinted code background and wrapping stay the same.
fn colored_code_body_lines(
    line: &str,
    width: usize,
    start: SgrStyle,
) -> (Vec<RenderedLine>, SgrStyle) {
    let expanded = line.replace('\t', "    ");
    let base = code_style();
    match sgr_segments(&expanded, start) {
        Some((segments, end)) => (
            code_lines_from_spans(
                segments
                    .into_iter()
                    .map(|(style, text)| Span::styled(text, style.apply(base)))
                    .collect(),
                width,
            ),
            end,
        ),
        None => (
            code_lines_from_spans(vec![Span::styled(expanded, start.apply(base))], width),
            start,
        ),
    }
}

fn code_lines_from_spans(source: Vec<Span<'static>>, width: usize) -> Vec<RenderedLine> {
    let wrapped = wrap_code_spans(source, width.saturating_sub(2).max(1));
    wrapped
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            let mut used = 2usize;
            let mut spans = vec![Span::styled("  ", code_style())];
            for span in line.spans {
                used += span.content.width();
                spans.push(span);
            }
            if used < width {
                spans.push(Span::styled(" ".repeat(width - used), code_style()));
            }
            let logical = spans_plain_text(&spans);
            RenderedLine {
                line: Line::from(spans),
                copy: CopyLine {
                    logical,
                    visual_to_logical: None,
                    join: if index == 0 {
                        CopyJoin::Block
                    } else {
                        CopyJoin::Direct
                    },
                    prefix: 2,
                    chrome: false,
                    table: false,
                },
            }
        })
        .collect()
}

/// A prose line whose SGR runs each keep their color, with inline Markdown
/// parsed inside every run.
fn colored_paragraph_lines(
    line: &str,
    base: Style,
    width: usize,
    start: SgrStyle,
    bidi: bool,
) -> (Vec<RenderedLine>, SgrStyle) {
    match sgr_segments(line, start) {
        Some((segments, end)) => {
            let mut spans = Vec::new();
            for (style, text) in segments {
                spans.extend(inline_spans(&text, style.apply(base)));
            }
            (wrap_prose(spans, width, 0, bidi, 0), end)
        }
        None => (
            wrap_prose(inline_spans(line, start.apply(base)), width, 0, bidi, 0),
            start,
        ),
    }
}

/// Advances the carried SGR state across a line that a block branch
/// formatted from its plain text, so a reset on that line still restores the
/// default color for the lines after it.
fn advance_sgr(source: &str, carried: SgrStyle) -> SgrStyle {
    match sgr_segments(source, carried) {
        Some((_, end)) => end,
        None => carried,
    }
}

fn starts_markdown_block(line: &str, next: Option<&str>) -> bool {
    let trimmed = line.trim_start();
    if fenced_code_language(line).is_some()
        || heading(line).is_some()
        || list_prefix(line).is_some()
        || horizontal_rule(line)
        || trimmed.starts_with("> ")
    {
        return true;
    }
    table_cells(line).is_some()
        && next
            .and_then(table_cells)
            .is_some_and(|separator| table_separator(&separator))
}

fn starts_plain_paragraph(line: &str, next: Option<&str>) -> bool {
    !line.trim().is_empty()
        && line.trim_start().len() == line.len()
        && !starts_markdown_block(line, next)
}

fn horizontal_rule(line: &str) -> bool {
    let line = line.trim();
    if line.len() < 3 {
        return false;
    }
    ["-", "*", "_"].iter().any(|marker| {
        let mut chars = line.chars();
        chars.all(|character| character.to_string() == *marker)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnAlign {
    Left,
    Center,
    Right,
}

fn table_cells(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    let cells = trimmed
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect::<Vec<_>>();
    if cells.len() < 2 || cells.iter().all(|cell| cell.is_empty()) {
        return None;
    }
    Some(cells)
}

fn table_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let cell = cell.trim();
            let unsigned = cell.strip_prefix(':').unwrap_or(cell);
            let unsigned = unsigned.strip_suffix(':').unwrap_or(unsigned);
            unsigned.len() >= 3 && unsigned.chars().all(|character| character == '-')
        })
}

fn column_align(cell: &str) -> ColumnAlign {
    let trimmed = cell.trim();
    match (trimmed.starts_with(':'), trimmed.ends_with(':')) {
        (true, true) => ColumnAlign::Center,
        (false, true) => ColumnAlign::Right,
        _ => ColumnAlign::Left,
    }
}

fn cell_width(text: &str) -> usize {
    let plain = strip_sgr(text);
    let text = plain.as_deref().unwrap_or(text);
    inline_spans(text, Style::default())
        .iter()
        .map(|span| span.content.width())
        .sum()
}

/// A cell keeps SGR color just like prose. The input table colors argument
/// values by JSON type, and a harness string may carry its own color.
fn cell_spans(text: &str, base: Style) -> Vec<Span<'static>> {
    match sgr_segments(text, SgrStyle::default()) {
        Some((segments, _)) => segments
            .into_iter()
            .flat_map(|(style, text)| inline_spans(&text, style.apply(base)))
            .collect(),
        None => inline_spans(text, base),
    }
}

struct PaddedCell {
    spans: Vec<Span<'static>>,
    logical: String,
    visual_to_logical: Vec<usize>,
}

fn pad_cell(cell: RenderedLine, width: usize, align: ColumnAlign, base: Style) -> PaddedCell {
    let used = cell
        .line
        .spans
        .iter()
        .map(|span| span.content.width())
        .sum::<usize>();
    let padding = width.saturating_sub(used);
    let (left, right) = match align {
        ColumnAlign::Left => (0, padding),
        ColumnAlign::Right => (padding, 0),
        ColumnAlign::Center => (padding / 2, padding - padding / 2),
    };
    let visual_chars = cell
        .line
        .spans
        .iter()
        .map(|span| span.content.chars().count())
        .sum::<usize>();
    let mut spans = Vec::new();
    let mut logical = String::new();
    let mut map = Vec::new();
    if left > 0 {
        spans.push(Span::styled(" ".repeat(left), base));
        logical.push_str(&" ".repeat(left));
        map.extend(0..left);
    }
    spans.extend(cell.line.spans);
    logical.push_str(&cell.copy.logical);
    match &cell.copy.visual_to_logical {
        Some(mapping) => map.extend(mapping.iter().map(|index| left + index)),
        None => map.extend((0..visual_chars).map(|index| left + index)),
    }
    if right > 0 {
        let start = logical.chars().count();
        spans.push(Span::styled(" ".repeat(right), base));
        logical.push_str(&" ".repeat(right));
        map.extend(start..start + right);
    }
    PaddedCell {
        spans,
        logical,
        visual_to_logical: map,
    }
}

fn table_row(
    cells: &[String],
    widths: &[usize],
    aligns: &[ColumnAlign],
    style: Style,
    bidi: bool,
) -> Vec<RenderedLine> {
    let wrapped = widths
        .iter()
        .enumerate()
        .map(|(index, width)| {
            wrap_prose(
                cell_spans(cells.get(index).map(String::as_str).unwrap_or(""), style),
                (*width).max(1),
                0,
                bidi,
                0,
            )
            .into_iter()
            .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    let mut lines = Vec::new();
    for row in 0..height {
        let mut spans = Vec::new();
        let mut logical = String::new();
        let mut visual_map = Vec::new();
        for (column, width) in widths.iter().enumerate() {
            if column > 0 {
                let separator = " │ ";
                spans.push(Span::styled(separator, Style::default().fg(COLORS.border)));
                let start = logical.chars().count();
                logical.push_str(separator);
                visual_map.extend(start..start + separator.chars().count());
            }
            let cell = wrapped[column]
                .get(row)
                .cloned()
                .unwrap_or_else(|| RenderedLine::identity(Line::default()));
            let padded = pad_cell(cell, *width, aligns[column], style);
            let offset = logical.chars().count();
            logical.push_str(&padded.logical);
            visual_map.extend(padded.visual_to_logical.iter().map(|index| offset + index));
            spans.extend(padded.spans);
        }
        let visual = spans_plain_text(&spans);
        let visual_to_logical = (visual != logical).then_some(visual_map);
        lines.push(RenderedLine {
            line: Line::from(spans),
            copy: CopyLine {
                logical,
                visual_to_logical,
                join: CopyJoin::Block,
                prefix: 0,
                chrome: false,
                table: true,
            },
        });
    }
    lines
}

/// A table that cannot keep a readable grid becomes one labeled record per
/// body row. The fallback keeps every value visible and lets each field wrap
/// under its own label instead of exposing the source pipes.
fn render_table_records(
    header: &[String],
    rows: &[Vec<String>],
    width: usize,
    bidi: bool,
) -> Vec<RenderedLine> {
    if header.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut first_record = true;
    for row in rows {
        let mut fields = Vec::new();
        for index in 0..header.len() {
            let value = row.get(index).map(String::as_str).unwrap_or("").trim();
            if value.is_empty() {
                continue;
            }
            let label = header
                .get(index)
                .map(|label| label.trim().trim_end_matches(':'))
                .filter(|label| !label.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("Column {}", index + 1));
            let hanging = label.width() + 2;
            let mut spans = vec![
                Span::styled(
                    label,
                    Style::default()
                        .fg(COLORS.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(": ", Style::default().fg(COLORS.border)),
            ];
            spans.extend(inline_spans(value, Style::default().fg(COLORS.text)));
            fields.extend(wrap_prose(spans, width, hanging, bidi, 0));
        }
        if fields.is_empty() {
            continue;
        }
        if !first_record {
            lines.push(RenderedLine::identity(Line::default()));
        }
        lines.extend(fields);
        first_record = false;
    }
    lines
}

fn render_table(
    header: &[String],
    aligns: &[ColumnAlign],
    rows: &[Vec<String>],
    width: usize,
    bidi: bool,
) -> Option<Vec<RenderedLine>> {
    let columns = header.len();
    if columns == 0 {
        return None;
    }
    let fixed = 3 * (columns - 1);
    if width <= fixed + columns {
        return None;
    }
    let available = width - fixed;
    let mut widths = vec![3usize; columns];
    for row in std::iter::once(header).chain(rows.iter().map(Vec::as_slice)) {
        for (index, cell) in row.iter().enumerate().take(columns) {
            widths[index] = widths[index].max(cell_width(cell));
        }
    }
    while widths.iter().sum::<usize>() > available {
        let (index, _) = widths
            .iter()
            .enumerate()
            .filter(|(_, width)| **width > 3)
            .max_by_key(|(_, width)| **width)?;
        widths[index] -= 1;
    }
    let mut lines = table_row(
        header,
        &widths,
        aligns,
        Style::default()
            .fg(COLORS.accent)
            .add_modifier(Modifier::BOLD),
        bidi,
    );
    let mut separator = String::new();
    for (index, width) in widths.iter().enumerate() {
        if index > 0 {
            separator.push('─');
            separator.push('┼');
            separator.push('─');
        }
        separator.push_str(&"─".repeat(*width));
    }
    lines.push(RenderedLine::chrome(Line::styled(
        separator,
        Style::default().fg(COLORS.border),
    )));
    for row in rows {
        lines.extend(table_row(
            row,
            &widths,
            aligns,
            Style::default().fg(COLORS.text),
            bidi,
        ));
    }
    Some(lines)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CopyTarget {
    Code {
        language: Option<String>,
        content: String,
    },
    Quote(String),
}

fn split_line_ending(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    }
}

fn quote_line_body(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 {
        return None;
    }
    let rest = line.get(spaces..)?;
    rest.strip_prefix('>')
        .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
}

fn leading_spaces(line: &str) -> Option<usize> {
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 || line.as_bytes().get(spaces) == Some(&b'\t') {
        None
    } else {
        Some(spaces)
    }
}

fn fence_open(line: &str) -> Option<(u8, usize, usize, Option<String>)> {
    let indent = leading_spaces(line)?;
    let trimmed = &line[indent..];
    let fence = *trimmed.as_bytes().first()?;
    if fence != b'`' && fence != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|byte| *byte == fence).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed.get(count..)?;
    if fence == b'`' && rest.contains('`') {
        return None;
    }
    let info = rest.trim();
    let language = info
        .split([',', ' ', '\t'])
        .next()
        .filter(|language| !language.is_empty())
        .map(str::to_owned);
    Some((fence, count, indent, language))
}

fn fence_closes(line: &str, fence: u8, minimum: usize) -> bool {
    let Some(indent) = leading_spaces(line) else {
        return false;
    };
    let trimmed = &line[indent..];
    let count = trimmed.bytes().take_while(|byte| *byte == fence).count();
    count >= minimum
        && trimmed
            .get(count..)
            .is_some_and(|rest| rest.trim().is_empty())
}

fn strip_fence_indent(line: &str, indent: usize) -> &str {
    let strip = line
        .bytes()
        .take_while(|byte| *byte == b' ')
        .count()
        .min(indent);
    &line[strip..]
}

fn quote_line_has_prose(line: &str) -> bool {
    if leading_spaces(line).is_none() {
        return false;
    }
    let trimmed = line.trim();
    !trimmed.is_empty()
        && !trimmed.chars().all(|character| {
            character.is_whitespace()
                || matches!(
                    character,
                    '>' | '#' | '-' | '*' | '_' | '=' | '`' | '~' | '|' | ':' | '.'
                )
        })
}

fn collect_code_body(
    lines: &[&str],
    mut index: usize,
    fence: u8,
    minimum: usize,
    indent: usize,
) -> (String, usize) {
    let mut content = String::new();
    while index < lines.len() {
        let (body, eol) = split_line_ending(lines[index]);
        index += 1;
        if fence_closes(body, fence, minimum) {
            break;
        }
        content.push_str(strip_fence_indent(body, indent));
        content.push_str(eol);
    }
    (content, index)
}

fn collect_quote_targets(lines: &[&str], targets: &mut Vec<CopyTarget>) {
    let mut quote = String::new();
    let mut inner = Vec::with_capacity(lines.len());
    for line in lines {
        let (body, eol) = split_line_ending(line);
        let inner_body = quote_line_body(body).unwrap_or(body);
        quote.push_str(inner_body);
        quote.push_str(eol);
        inner.push((inner_body, eol));
    }

    let mut inner_targets = Vec::new();
    let mut has_prose = false;
    let mut index = 0usize;
    while index < inner.len() {
        let body = inner[index].0;
        if let Some((fence, minimum, indent, language)) = fence_open(body) {
            let mut content = String::new();
            index += 1;
            while index < inner.len() {
                let (body, eol) = inner[index];
                index += 1;
                if fence_closes(body, fence, minimum) {
                    break;
                }
                content.push_str(strip_fence_indent(body, indent));
                content.push_str(eol);
            }
            inner_targets.push(CopyTarget::Code { language, content });
            continue;
        }
        if quote_line_has_prose(body) {
            has_prose = true;
        }
        index += 1;
    }

    if has_prose {
        targets.push(CopyTarget::Quote(quote));
    }
    targets.extend(inner_targets);
}

/// Extracts copyable response parts in source order: fenced code blocks and
/// blockquotes that contain prose. Indented code blocks are ignored, fenced
/// code keeps its exact bytes and line endings, and a quote strips only its
/// top-level `>` prefix so nested Markdown stays intact.
pub(crate) fn extract_copy_targets(source: &str) -> Vec<CopyTarget> {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut targets = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let (body, _) = split_line_ending(lines[index]);
        if quote_line_body(body).is_some() {
            let start = index;
            while index < lines.len() {
                let (body, _) = split_line_ending(lines[index]);
                if quote_line_body(body).is_some() {
                    index += 1;
                } else {
                    break;
                }
            }
            collect_quote_targets(&lines[start..index], &mut targets);
            continue;
        }
        if let Some((fence, minimum, indent, language)) = fence_open(body) {
            let (content, next) = collect_code_body(&lines, index + 1, fence, minimum, indent);
            targets.push(CopyTarget::Code { language, content });
            index = next;
            continue;
        }
        index += 1;
    }
    targets
}

/// Renders Markdown into terminal lines. Fence markers are removed, code keeps
/// its own tinted background, and every returned row is at most `width` cells.
pub fn render(text: &str, width: usize) -> Vec<Line<'static>> {
    render_document_with_bidi(text, width, bidi_layout_enabled()).lines
}

pub(super) fn render_document(text: &str, width: usize) -> RenderedDocument {
    render_document_with_bidi(text, width, bidi_layout_enabled())
}

pub(super) fn render_document_with_bidi(text: &str, width: usize, bidi: bool) -> RenderedDocument {
    let width = width.max(1);
    let raw_lines = text
        .split('\n')
        .map(|raw| raw.strip_suffix('\r').unwrap_or(raw))
        .collect::<Vec<_>>();
    let mut output: Vec<RenderedLine> = Vec::new();
    let mut in_code = false;
    let mut fence_kind = CodeLanguage::Other;
    // Color carries across lines, as a terminal keeps its current SGR state.
    let mut carried = SgrStyle::default();
    let mut index = 0usize;
    while index < raw_lines.len() {
        let source = raw_lines[index];
        let plain = strip_sgr(source);
        let line = plain.as_deref().unwrap_or(source);
        let trimmed = line.trim_start();
        if let Some(language) = fenced_code_language(line) {
            if in_code {
                in_code = false;
                fence_kind = CodeLanguage::Other;
            } else {
                in_code = true;
                fence_kind = code_language(language);
                output.push(RenderedLine::chrome(code_header_line(language, width)));
            }
            index += 1;
            continue;
        }
        if in_code {
            if source.contains('\u{1b}') || carried != SgrStyle::default() {
                let (body, end) = colored_code_body_lines(source, width, carried);
                output.extend(body);
                carried = end;
            } else {
                output.extend(code_body_lines(line, fence_kind, width));
            }
            index += 1;
            continue;
        }
        if line.trim().is_empty() {
            output.push(RenderedLine::identity(Line::default()));
            index += 1;
            continue;
        }
        if let Some(header) = table_cells(line) {
            if let Some(separator) = raw_lines.get(index + 1).and_then(|line| table_cells(line)) {
                if table_separator(&separator) {
                    let columns = header.len();
                    let aligns = (0..columns)
                        .map(|column| {
                            separator
                                .get(column)
                                .map(|cell| column_align(cell))
                                .unwrap_or(ColumnAlign::Left)
                        })
                        .collect::<Vec<_>>();
                    let mut table_rows = Vec::new();
                    let mut cursor = index + 2;
                    while cursor < raw_lines.len() {
                        let Some(cells) = table_cells(raw_lines[cursor]) else {
                            break;
                        };
                        if table_separator(&cells) {
                            break;
                        }
                        table_rows.push(cells);
                        cursor += 1;
                    }
                    if let Some(table) = render_table(&header, &aligns, &table_rows, width, bidi) {
                        output.extend(table);
                        index = cursor;
                        continue;
                    }
                    if !table_rows.is_empty() {
                        output.extend(render_table_records(&header, &table_rows, width, bidi));
                        index = cursor;
                        continue;
                    }
                }
            }
        }
        if horizontal_rule(line) {
            output.push(RenderedLine::chrome(Line::styled(
                "─".repeat(width),
                Style::default().fg(COLORS.border),
            )));
            index += 1;
            continue;
        }
        if let Some((level, content)) = heading(line) {
            let style = match level {
                1 => Style::default()
                    .fg(COLORS.accent)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                2 => Style::default()
                    .fg(COLORS.secondary)
                    .add_modifier(Modifier::BOLD),
                3 => Style::default()
                    .fg(COLORS.text)
                    .add_modifier(Modifier::BOLD | Modifier::ITALIC),
                _ => Style::default()
                    .fg(COLORS.muted)
                    .add_modifier(Modifier::ITALIC),
            };
            let spans = inline_spans(content, style);
            output.extend(wrap_prose(spans, width, 0, bidi, 0));
            carried = advance_sgr(source, carried);
            index += 1;
            continue;
        }
        if let Some(content) = trimmed.strip_prefix("> ") {
            let mut spans = vec![Span::styled("│ ", Style::default().fg(COLORS.secondary))];
            spans.extend(inline_spans(content, Style::default().fg(COLORS.muted)));
            output.extend(wrap_prose(spans, width, 2, bidi, 2));
            carried = advance_sgr(source, carried);
            index += 1;
            continue;
        }
        if let Some(ListPrefix {
            prefix,
            depth,
            kind,
            content,
        }) = list_prefix(line)
        {
            let prefix_style = match kind {
                ListKind::Bullet => Style::default().fg(match depth {
                    0 => COLORS.accent,
                    1 => COLORS.secondary,
                    _ => COLORS.muted,
                }),
                ListKind::Ordered => Style::default().fg(match depth {
                    0 => COLORS.secondary,
                    1 => COLORS.accent,
                    _ => COLORS.muted,
                }),
                ListKind::Todo(false) => Style::default().fg(COLORS.muted),
                ListKind::Todo(true) => Style::default().fg(COLORS.success),
            };
            let prefix_width = prefix.width();
            let prefix_chars = prefix.chars().count();
            let mut spans = vec![Span::styled(prefix, prefix_style)];
            spans.extend(inline_spans(content, Style::default().fg(COLORS.text)));
            output.extend(wrap_prose(spans, width, prefix_width, bidi, prefix_chars));
            carried = advance_sgr(source, carried);
            index += 1;
            continue;
        }
        if source.contains('\u{1b}') || carried != SgrStyle::default() {
            let (paragraph, end) = colored_paragraph_lines(
                source,
                Style::default().fg(COLORS.text),
                width,
                carried,
                bidi,
            );
            output.extend(paragraph);
            carried = end;
            index += 1;
            continue;
        }
        let mut paragraph = line.to_string();
        index += 1;
        while index < raw_lines.len()
            && !paragraph.ends_with("  ")
            && !raw_lines[index].contains('\u{1b}')
            && starts_plain_paragraph(raw_lines[index], raw_lines.get(index + 1).copied())
        {
            paragraph.push(' ');
            paragraph.push_str(raw_lines[index].trim());
            index += 1;
        }
        output.extend(wrap_plain_prose(
            inline_spans(&paragraph, Style::default().fg(COLORS.text)),
            width,
            bidi,
        ));
    }
    if output.is_empty() {
        output.push(RenderedLine::identity(Line::default()));
    }
    let mut lines = Vec::with_capacity(output.len());
    let mut copy = Vec::with_capacity(output.len());
    for row in output {
        lines.push(row.line);
        copy.push(row.copy);
    }
    RenderedDocument { lines, copy }
}

struct MarkdownCacheEntry {
    text: String,
    width: usize,
    document: Rc<RenderedDocument>,
}

#[derive(Default)]
pub(super) struct MarkdownCache {
    entries: Vec<MarkdownCacheEntry>,
}

impl MarkdownCache {
    pub(super) fn render(&mut self, text: &str, width: usize) -> Rc<RenderedDocument> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.width == width && entry.text == text)
        {
            let entry = self.entries.remove(index);
            let document = entry.document.clone();
            self.entries.insert(0, entry);
            return document;
        }
        let document = Rc::new(render_document(text, width));
        self.entries.insert(
            0,
            MarkdownCacheEntry {
                text: text.to_string(),
                width,
                document: document.clone(),
            },
        );
        self.entries.truncate(16);
        document
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'static>]) -> String {
        lines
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

    fn render_with_bidi(text: &str, width: usize, bidi: bool) -> Vec<Line<'static>> {
        render_document_with_bidi(text, width, bidi).lines
    }

    #[test]
    fn copy_targets_preserve_fenced_code_language_and_exact_content() {
        let markdown =
            "```python title=example\nprint('hi')\n```\n\n    ignored()\n\n~~~\nplain()\n~~~";
        assert_eq!(
            extract_copy_targets(markdown),
            vec![
                CopyTarget::Code {
                    language: Some("python".to_string()),
                    content: "print('hi')\n".to_string(),
                },
                CopyTarget::Code {
                    language: None,
                    content: "plain()\n".to_string(),
                },
            ]
        );
        assert_eq!(
            extract_copy_targets("```powershell\r\nGet-Item .\r\nWrite-Output ok\r\n```\r\n"),
            vec![CopyTarget::Code {
                language: Some("powershell".to_string()),
                content: "Get-Item .\r\nWrite-Output ok\r\n".to_string(),
            }]
        );
        assert_eq!(
            extract_copy_targets("```python,title=example\nprint('hi')\n```\n"),
            vec![CopyTarget::Code {
                language: Some("python".to_string()),
                content: "print('hi')\n".to_string(),
            }]
        );
    }

    #[test]
    fn copy_targets_respect_fence_indentation_and_strip_it_from_content() {
        assert!(
            extract_copy_targets("    ```sh\n    x\n    ```\n").is_empty(),
            "a four-space fence is indented code"
        );
        assert_eq!(
            extract_copy_targets("```sh\na\n    ```\nb\n```\n"),
            vec![CopyTarget::Code {
                language: Some("sh".to_string()),
                content: "a\n    ```\nb\n".to_string(),
            }]
        );
        assert_eq!(
            extract_copy_targets("  ```py\n  print('hi')\n    more()\n  ```\n"),
            vec![CopyTarget::Code {
                language: Some("py".to_string()),
                content: "print('hi')\n  more()\n".to_string(),
            }]
        );
    }

    #[test]
    fn copy_targets_preserve_nested_quote_markdown_and_source_order() {
        let markdown = "> outer **bold**\n> > inner *quote*\n> ```sh\n> nested()\n> ```\n";
        assert_eq!(
            extract_copy_targets(markdown),
            vec![
                CopyTarget::Quote(
                    "outer **bold**\n> inner *quote*\n```sh\nnested()\n```\n".to_string()
                ),
                CopyTarget::Code {
                    language: Some("sh".to_string()),
                    content: "nested()\n".to_string(),
                },
            ]
        );
    }

    #[test]
    fn copy_targets_exclude_blockquotes_without_prose() {
        let markdown = concat!(
            "> >\n\n",
            "> ```sh\n> code()\n> ```\n\n",
            ">     code()\n\n",
            "> prose with code\n>     code()\n\n",
            "> quoted prose\n"
        );
        assert_eq!(
            extract_copy_targets(markdown),
            vec![
                CopyTarget::Code {
                    language: Some("sh".to_string()),
                    content: "code()\n".to_string(),
                },
                CopyTarget::Quote("prose with code\n    code()\n".to_string()),
                CopyTarget::Quote("quoted prose\n".to_string()),
            ]
        );
    }

    #[test]
    fn strips_markdown_markers_and_styles_code() {
        let lines = render(
            "# Title\n\n- one **bold** and `code`\n\n```rust\nlet x = 1;\n```",
            80,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("Title"));
        assert!(!rendered.contains('#'));
        assert!(rendered.contains("• one bold and code"));
        assert!(rendered.contains("  let x = 1;"));
        assert!(!rendered.contains("```"));
        assert!(lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.style.bg == Some(COLORS.code_bg)));
    }

    #[test]
    fn wraps_every_row_to_the_requested_width() {
        let lines = render("alpha beta gamma delta", 8);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 8
        }));
        assert_eq!(
            text(&lines).split_whitespace().collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma", "delta"]
        );
    }

    #[test]
    fn paragraphs_break_between_words_not_inside_them() {
        let lines = render("alpha beta gamma delta", 12);
        assert_eq!(text(&lines), "alpha beta\ngamma delta");
    }

    #[test]
    fn list_continuations_use_a_hanging_indent() {
        let lines = render("- alpha beta gamma delta", 14);
        let rendered = text(&lines);
        let rows = rendered.lines().collect::<Vec<_>>();
        assert_eq!(rows[0], "• alpha beta", "{rendered}");
        assert_eq!(rows[1], "  gamma delta", "{rendered}");
    }

    #[test]
    fn blockquote_continuations_use_a_hanging_indent() {
        let lines = render("> alpha beta gamma delta", 14);
        let rendered = text(&lines);
        let rows = rendered.lines().collect::<Vec<_>>();
        assert_eq!(rows[0], "│ alpha beta", "{rendered}");
        assert_eq!(rows[1], "  gamma delta", "{rendered}");
    }

    #[test]
    fn blockquote_gutter_uses_the_secondary_color() {
        let lines = render("> quoted prose", 80);
        let gutter = lines[0]
            .spans
            .iter()
            .find(|span| span.content.contains('│'))
            .expect("blockquote gutter span");
        assert_eq!(gutter.style.fg, Some(COLORS.secondary));
        let prose = lines[0]
            .spans
            .iter()
            .find(|span| span.content.contains("quoted"))
            .expect("blockquote prose span");
        assert_eq!(prose.style.fg, Some(COLORS.muted));
    }

    #[test]
    fn sgr_resets_survive_a_parenthesized_list() {
        let lines = render("\x1b[31mred\n1) item\x1b[0m\nplain", 80);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        assert_eq!(spans[0].style.fg, Some(Color::Red));
        let plain = spans
            .iter()
            .find(|span| span.content.contains("plain"))
            .expect("plain span after the reset");
        assert_eq!(plain.style.fg, Some(COLORS.text));
    }

    #[test]
    fn wide_glyphs_are_counted_by_display_width() {
        let lines = render("浙江大学 浙江大学", 8);
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.width())
                .sum::<usize>()
                <= 8
        }));
    }

    #[test]
    fn ansi_sgr_colors_reach_the_rendered_spans() {
        let lines = render(
            "start \x1b[31mred\x1b[0m \x1b[1;32mbold green\x1b[0m \x1b[38;5;208morange\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[0m end",
            80,
        );
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let find = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content.contains(needle))
                .map(|span| span.style)
                .unwrap_or_else(|| panic!("missing span {needle} in {:?}", text(&lines)))
        };
        assert_eq!(find("red").fg, Some(Color::Red));
        let green = find("green");
        assert_eq!(green.fg, Some(Color::Green));
        assert!(green.add_modifier.contains(Modifier::BOLD));
        assert_eq!(find("orange").fg, Some(Color::Indexed(208)));
        assert_eq!(find("rgb").fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(find("start").fg, Some(COLORS.text));
        assert_eq!(find("end").fg, Some(COLORS.text));
    }

    #[test]
    fn ansi_sgr_colors_survive_after_a_table() {
        let lines = render(
            "Status table\n\n| Name | Value |\n| --- | ---: |\n| alpha | 1 |\n\n\x1b[38;2;255;0;0mRED\x1b[0m and plain\n",
            100,
        );
        let red = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains("RED"))
            .expect("RED span");
        assert_eq!(red.style.fg, Some(Color::Rgb(255, 0, 0)));
        assert!(text(&lines).contains("alpha"));
    }

    #[test]
    fn ansi_color_persists_until_a_reset() {
        let lines = render("\x1b[31mfirst\nsecond\x1b[0m\nthird", 40);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let style = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content.contains(needle))
                .map(|span| span.style)
                .unwrap_or_else(|| panic!("missing {needle} in {:?}", text(&lines)))
        };
        assert_eq!(style("first").fg, Some(Color::Red));
        assert_eq!(style("second").fg, Some(Color::Red));
        assert_eq!(style("third").fg, Some(COLORS.text));
        let code = render("```\n\x1b[32mgreen\nstill green\x1b[0m\nplain\n```", 40);
        let spans = code
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let green = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content.contains(needle))
                .map(|span| span.style.fg)
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        assert_eq!(green("green"), Some(Color::Green));
        assert_eq!(green("still green"), Some(Color::Green));
        assert_eq!(green("plain"), Some(COLORS.text));
    }

    #[test]
    fn ansi_sgr_colors_survive_a_code_block() {
        let lines = render("```\n\x1b[31mred\x1b[0m plain\n```", 40);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let red = spans
            .iter()
            .find(|span| span.content.contains("red"))
            .expect("red span");
        assert_eq!(red.style.fg, Some(Color::Red));
        assert_eq!(red.style.bg, Some(COLORS.code_bg));
        assert!(text(&lines).contains("plain"));
    }

    #[test]
    fn ansi_sgr_colors_survive_inside_a_table_cell() {
        let rendered = render(
            "| Name | Value |\n| --- | --- |\n| alpha | \u{1b}[38;2;255;0;0mRED\u{1b}[0m |\n",
            40,
        );
        let text = rendered
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("alpha"), "{text}");
        assert!(text.contains("RED"), "{text}");
        assert!(!text.contains("\u{1b}"), "{text}");
        let red = rendered
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains("RED"))
            .expect("red cell span");
        assert_eq!(red.style.fg, Some(Color::Rgb(255, 0, 0)));
        for line in &rendered {
            let width: usize = line.spans.iter().map(|span| span.content.width()).sum();
            assert!(width <= 40, "{width}: {line:?}");
        }
    }

    #[test]
    fn renders_tables_with_alignment_and_removes_markdown_pipes() {
        let lines = render(
            "| Name | Value |\n| --- | ---: |\n| alpha | 1 |\n| beta | 22 |\n\nafter",
            40,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("Name"), "{rendered}");
        assert!(rendered.contains("alpha"), "{rendered}");
        assert!(rendered.contains("beta"), "{rendered}");
        assert!(
            rendered.contains("alpha │     1"),
            "right alignment: {rendered}"
        );
        assert!(rendered.contains("│"), "{rendered}");
        assert!(rendered.contains("┼"), "{rendered}");
        assert!(!rendered.contains("| ---"), "{rendered}");
        assert!(rendered.contains("after"), "{rendered}");
        assert!(
            lines.iter().all(|line| line
                .spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 40),
            "every table row stays within the width"
        );
    }

    #[test]
    fn table_cells_keep_inline_markup_and_unicode_width() {
        let lines = render(
            "| Name | Value |\n| --- | --- |\n| **alpha** | `1` |\n| 浙江 | [docs](docs) |",
            40,
        );
        let rendered = text(&lines);
        for needle in ["alpha", "1", "浙江", "docs"] {
            assert!(rendered.contains(needle), "missing {needle}: {rendered}");
        }
        for marker in ["**", "`", "]("] {
            assert!(!rendered.contains(marker), "raw {marker}: {rendered}");
        }
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing {needle}: {spans:?}"))
        };
        assert!(span("alpha").style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(span("1").style.bg, Some(COLORS.code_bg));
        assert!(span("docs")
            .style
            .add_modifier
            .contains(Modifier::UNDERLINED));
        assert_eq!(cell_width("浙江"), 4);
        let widths = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.width())
                    .sum::<usize>()
            })
            .collect::<Vec<_>>();
        assert_eq!(widths.len(), 4, "{rendered}");
        assert!(widths.iter().all(|width| *width == widths[0]), "{widths:?}");
        assert!(widths[0] <= 40, "{widths:?}");
    }

    #[test]
    fn narrow_tables_wrap_cells_without_exceeding_the_width() {
        let lines = render(
            "| Key | Detail |\n| --- | --- |\n| alpha | one two three four five |",
            24,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("alpha"), "{rendered}");
        assert!(rendered.contains("one two"), "{rendered}");
        assert!(rendered.contains("three"), "{rendered}");
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 24
        }));
    }

    #[test]
    fn impossible_tables_fall_back_to_labeled_records() {
        let lines = render(
            "| Owner | State | Branch | Commit | Checks | Note |\n| --- | --- | --- | --- | --- | --- |\n| alice | ready | main | abc1234 | green | ship it |\n\nafter",
            24,
        );
        let rendered = text(&lines);
        assert!(!rendered.contains("| ---"), "{rendered}");
        assert!(!rendered.contains('┼'), "{rendered}");
        for field in [
            "Owner: alice",
            "State: ready",
            "Branch: main",
            "Commit: abc1234",
            "Checks: green",
            "Note: ship it",
        ] {
            assert!(rendered.contains(field), "missing {field}: {rendered}");
        }
        assert_eq!(rendered.matches("after").count(), 1, "{rendered}");
        assert!(
            lines.iter().all(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.width())
                    .sum::<usize>()
                    <= 24
            }),
            "every record row stays inside the width: {rendered}"
        );
    }

    #[test]
    fn plain_pipe_text_is_not_mistaken_for_a_table() {
        let rendered = text(&render("cmd | grep x\nnot a table", 80));
        assert!(rendered.contains("cmd | grep x"), "{rendered}");
        assert!(rendered.contains("not a table"), "{rendered}");
        assert!(!rendered.contains("┼"), "{rendered}");
    }

    #[test]
    fn prose_dollars_stay_literal_in_cjk_text() {
        let input = "把$name改成$title，再检查“$user”和“$pass”。每月100$到200$左右。";
        assert_eq!(text(&render(input, 80)), input);
    }

    #[test]
    fn links_keep_the_label_and_url_unless_they_match() {
        let rendered = text(&render("[docs](https://example.com)", 80));
        assert_eq!(rendered, "docs (https://example.com)");
        let file = text(&render("[src/main.rs](src/main.rs)", 80));
        assert_eq!(file, "src/main.rs");
    }

    #[test]
    fn link_labels_keep_nested_brackets() {
        let rendered = text(&render("[outer [inner]](https://example.com)", 80));
        assert_eq!(rendered, "outer [inner] (https://example.com)");
    }

    #[test]
    fn link_urls_keep_nested_parentheses() {
        let rendered = text(&render("[docs](https://example.com/a_(b))", 80));
        assert_eq!(rendered, "docs (https://example.com/a_(b))");
    }

    #[test]
    fn link_labels_keep_a_zero_width_non_joiner() {
        let rendered = text(&render("[a\u{200c}b](https://example.com)", 80));
        assert_eq!(rendered, "a\u{200c}b (https://example.com)");
    }

    #[test]
    fn link_punctuation_stays_outside_the_destination() {
        let rendered = text(&render("[docs](https://example.com).", 80));
        assert_eq!(rendered, "docs (https://example.com).");
    }

    #[test]
    fn a_bare_url_is_underlined_and_keeps_its_text() {
        let lines = render("see https://baton.openbrowser.me/docs now", 80);
        assert_eq!(text(&lines), "see https://baton.openbrowser.me/docs now");
        assert!(lines.iter().flat_map(|line| line.spans.iter()).any(|span| {
            span.content.contains("https://baton.openbrowser.me/docs")
                && span.style.fg == Some(COLORS.secondary)
                && span.style.add_modifier.contains(Modifier::UNDERLINED)
        }));
    }

    #[test]
    fn a_bare_url_leaves_sentence_punctuation_plain() {
        let lines = render("visit https://example.com. then", 80);
        assert_eq!(text(&lines), "visit https://example.com. then");
        assert!(lines.iter().flat_map(|line| line.spans.iter()).any(|span| {
            span.content == "https://example.com"
                && span.style.add_modifier.contains(Modifier::UNDERLINED)
        }));
    }

    #[test]
    fn an_angle_bracket_autolink_drops_the_brackets_and_keeps_the_style() {
        let lines = render("<https://example.com/path> then", 80);
        assert_eq!(text(&lines), "https://example.com/path then");
        assert!(lines.iter().flat_map(|line| line.spans.iter()).any(|span| {
            span.content == "https://example.com/path"
                && span.style.add_modifier.contains(Modifier::UNDERLINED)
        }));
    }

    #[test]
    fn soft_wrapped_paragraphs_reflow_to_the_terminal_width() {
        let lines = render(
            "A paragraph that the model\nwrapped early\nfor no reason.",
            80,
        );
        assert_eq!(lines.len(), 1, "{}", text(&lines));
        assert_eq!(
            text(&lines),
            "A paragraph that the model wrapped early for no reason."
        );
    }

    #[test]
    fn fenced_code_names_its_language_and_fills_the_row() {
        let lines = render("```rust\nlet x = 1;\n```", 24);
        let rendered = text(&lines);
        assert!(rendered.starts_with("  rust "), "{rendered}");
        let header = &lines[0];
        let header_width: usize = header.spans.iter().map(|span| span.content.width()).sum();
        assert_eq!(header_width, 24, "the language header fills the width");
        assert!(header
            .spans
            .iter()
            .all(|span| span.style.bg == Some(COLORS.code_bg)));
        let code_row = lines
            .iter()
            .find(|line| text(std::slice::from_ref(line)).contains("let x = 1;"))
            .expect("code row");
        let code_width: usize = code_row.spans.iter().map(|span| span.content.width()).sum();
        assert_eq!(code_width, 24, "the code band fills the width");
        assert!(code_row
            .spans
            .iter()
            .all(|span| span.style.bg == Some(COLORS.code_bg)));
    }

    #[test]
    fn a_long_code_language_label_is_clipped_to_the_width() {
        let lines = render(
            "```a-very-long-language-name-that-does-not-fit\nlet x = 1;\n```",
            16,
        );
        assert!(lines.iter().all(|line| {
            line.spans
                .iter()
                .map(|span| span.content.chars().count())
                .sum::<usize>()
                <= 16
        }));
    }

    #[test]
    fn nested_inline_markup_keeps_inner_styles_without_markers() {
        let lines = render("**run `baton` now** and ***strong emphasis***", 80);
        let rendered = text(&lines);
        assert_eq!(rendered, "run baton now and strong emphasis");
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let code = spans
            .iter()
            .find(|span| span.content == "baton")
            .expect("inline code span");
        assert_eq!(code.style.bg, Some(COLORS.code_bg));
        let bold = spans
            .iter()
            .find(|span| span.content == "run")
            .expect("bold run");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        for word in ["strong", "emphasis"] {
            let span = spans
                .iter()
                .find(|span| span.content == word)
                .expect("triple emphasis span");
            assert!(span.style.add_modifier.contains(Modifier::BOLD), "{word}");
            assert!(span.style.add_modifier.contains(Modifier::ITALIC), "{word}");
        }
        assert!(!rendered.contains('`'));
        assert!(!rendered.contains('*'));
    }

    #[test]
    fn link_labels_parse_inline_markup() {
        let rendered = text(&render(
            "[run `baton` here](https://baton.openbrowser.me)",
            90,
        ));
        assert!(
            rendered.starts_with("run baton here (https://baton.openbrowser.me)"),
            "{rendered}"
        );
        assert!(!rendered.contains('`'), "{rendered}");
    }

    #[test]
    fn intraword_underscores_stay_literal() {
        let rendered = text(&render("foo__bar__baz and foo_bar_baz", 60));
        assert_eq!(rendered, "foo__bar__baz and foo_bar_baz");
    }

    #[test]
    fn headings_render_as_plain_text_without_hashes() {
        let rendered = text(&render("# One\n## Two\n### Three\n#### Four", 80));
        assert_eq!(rendered, "One\nTwo\nThree\nFour");
    }

    #[test]
    fn heading_levels_use_distinct_colors_and_weight() {
        let lines = render("# One\n## Two\n### Three\n#### Four", 80);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing span {needle}: {spans:?}"))
        };
        let one = span("One");
        assert_eq!(one.style.fg, Some(COLORS.accent));
        assert!(one
            .style
            .add_modifier
            .contains(Modifier::BOLD | Modifier::UNDERLINED));
        let two = span("Two");
        assert_eq!(two.style.fg, Some(COLORS.secondary));
        assert!(two.style.add_modifier.contains(Modifier::BOLD));
        assert!(!two.style.add_modifier.contains(Modifier::UNDERLINED));
        let three = span("Three");
        assert_eq!(three.style.fg, Some(COLORS.text));
        assert!(three
            .style
            .add_modifier
            .contains(Modifier::BOLD | Modifier::ITALIC));
        let four = span("Four");
        assert_eq!(four.style.fg, Some(COLORS.muted));
        assert!(four.style.add_modifier.contains(Modifier::ITALIC));
        assert!(!four.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn headings_parse_inline_markup() {
        let lines = render("## Use `baton` and **codex** now", 80);
        let rendered = text(&lines);
        assert_eq!(rendered, "Use baton and codex now");
        assert!(!rendered.contains('`'), "{rendered}");
        assert!(!rendered.contains("**"), "{rendered}");
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let code = spans
            .iter()
            .find(|span| span.content == "baton")
            .expect("inline code span");
        assert_eq!(code.style.bg, Some(COLORS.code_bg));
        let bold = spans
            .iter()
            .find(|span| span.content == "codex")
            .expect("bold span");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn inline_italic_bold_and_strikethrough_carry_their_modifier() {
        let lines = render("*italic* **bold** ~~gone~~", 80);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing span {needle}: {spans:?}"))
        };
        assert!(span("italic").style.add_modifier.contains(Modifier::ITALIC));
        assert!(span("bold").style.add_modifier.contains(Modifier::BOLD));
        assert!(span("gone")
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT));
    }

    #[test]
    fn arithmetic_asterisks_and_snake_case_stay_literal() {
        let lines = render("2 * 3 * 4 and foo_bar_baz", 80);
        assert_eq!(text(&lines), "2 * 3 * 4 and foo_bar_baz");
        assert!(lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .all(|span| !span.style.add_modifier.contains(Modifier::ITALIC)));
    }

    #[test]
    fn task_lists_get_checkboxes_and_nested_bullets_use_a_smaller_marker() {
        let rendered = text(&render("- [ ] todo\n- [x] done\n  - nested", 80));
        assert!(rendered.contains("☐ todo"), "{rendered}");
        assert!(rendered.contains("☑ done"), "{rendered}");
        assert!(rendered.contains("  ◦ nested"), "{rendered}");
        assert!(!rendered.contains("[ ]"), "{rendered}");
        assert!(!rendered.contains("[x]"), "{rendered}");
    }

    #[test]
    fn nested_bullets_and_ordered_numbers_use_depth_colors() {
        let lines = render(
            "- top\n  - nested\n    - deep\n- [x] done\n1. one\n  1. sub\n2. two\n  2. sub two",
            80,
        );
        let rendered = text(&lines);
        assert!(rendered.contains("• top"), "{rendered}");
        assert!(rendered.contains("  ◦ nested"), "{rendered}");
        assert!(rendered.contains("    ▪ deep"), "{rendered}");
        assert!(rendered.contains("  1. sub"), "{rendered}");
        assert!(rendered.contains("  2. sub two"), "{rendered}");
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing span {needle}: {spans:?}"))
        };
        assert_eq!(span("•").style.fg, Some(COLORS.accent));
        assert_eq!(span("◦").style.fg, Some(COLORS.secondary));
        assert_eq!(span("▪").style.fg, Some(COLORS.muted));
        assert_eq!(span("☑").style.fg, Some(COLORS.success));
        let before = |needle: &str, index: usize| {
            spans[..index]
                .iter()
                .rev()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing {needle} before {index}: {spans:?}"))
        };
        let one = spans
            .iter()
            .position(|span| span.content == "one")
            .expect("top-level ordered item");
        let two = spans
            .iter()
            .position(|span| span.content == "two")
            .expect("top-level ordered item two");
        let sub = spans
            .iter()
            .position(|span| span.content == "sub")
            .expect("sub-numbered item");
        assert_eq!(before("1.", one).style.fg, Some(COLORS.secondary));
        assert_eq!(before("2.", two).style.fg, Some(COLORS.secondary));
        assert_eq!(before("1.", sub).style.fg, Some(COLORS.accent));
        let second_sub = spans
            .iter()
            .enumerate()
            .filter(|(_, span)| span.content == "sub")
            .nth(1)
            .map(|(index, _)| index)
            .expect("second sub-numbered item");
        let second_sub_text = spans[second_sub + 1..]
            .iter()
            .position(|span| span.content == "two")
            .map(|offset| second_sub + 1 + offset)
            .expect("second sub-numbered text");
        assert_eq!(before("2.", second_sub_text).style.fg, Some(COLORS.accent));
    }

    #[test]
    fn ordered_lists_accept_parenthesis_delimiters() {
        let rendered = text(&render("1) one\n2) two", 80));
        assert_eq!(rendered, "1. one\n2. two");
    }

    #[test]
    fn rust_code_uses_distinct_token_colors() {
        let lines = render(
            "```rust\nlet answer = \"yes\"; // note\nfn main() { let n = 42; }\n```",
            80,
        );
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        let span = |needle: &str| {
            spans
                .iter()
                .find(|span| span.content == needle)
                .copied()
                .unwrap_or_else(|| panic!("missing span {needle}: {spans:?}"))
        };
        assert_eq!(span("let").style.fg, Some(COLORS.secondary));
        assert_eq!(span("\"yes\"").style.fg, Some(COLORS.success));
        assert_eq!(span("42").style.fg, Some(COLORS.warning));
        assert_eq!(span("// note").style.fg, Some(COLORS.muted));
        assert!(span("// note")
            .style
            .add_modifier
            .contains(Modifier::ITALIC));
        assert_eq!(span("main").style.fg, Some(COLORS.accent));
        assert!(spans
            .iter()
            .filter(|span| !span.content.is_empty())
            .all(|span| span.style.bg == Some(COLORS.code_bg)));
    }

    #[test]
    fn diff_code_tints_added_and_removed_lines() {
        let lines = render("```diff\n+added\n-removed\n```", 40);
        let spans = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .collect::<Vec<_>>();
        assert!(spans
            .iter()
            .any(|span| span.content == "+added" && span.style.fg == Some(COLORS.success)));
        assert!(spans
            .iter()
            .any(|span| span.content == "-removed" && span.style.fg == Some(COLORS.error)));
    }

    #[test]
    fn cache_reuses_the_same_markdown_and_width() {
        let mut cache = MarkdownCache::default();
        let first = cache.render("# title", 80);
        let second = cache.render("# title", 80);
        assert!(Rc::ptr_eq(&first, &second));
        let narrow = cache.render("# title", 20);
        assert!(!Rc::ptr_eq(&first, &narrow));
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn cache_stays_bounded() {
        let mut cache = MarkdownCache::default();
        for index in 0..20 {
            cache.render(&format!("# heading {index}"), 80);
        }
        assert_eq!(cache.entries.len(), 16);
    }

    #[test]
    fn the_bidi_gate_prefers_an_override_and_known_ltr_only_terminals() {
        assert!(bidi_layout_for(Some("1"), None, None, None));
        assert!(!bidi_layout_for(
            Some("off"),
            Some("1"),
            Some("ghostty"),
            Some("alacritty")
        ));
        assert!(bidi_layout_for(None, Some("session"), None, None));
        assert!(bidi_layout_for(None, None, Some("Ghostty"), None));
        assert!(bidi_layout_for(None, None, None, Some("alacritty")));
        assert!(!bidi_layout_for(
            None,
            None,
            Some("iTerm.app"),
            Some("xterm-256color")
        ));
    }

    #[test]
    fn a_hebrew_paragraph_is_reordered_only_when_the_pass_is_on() {
        assert_eq!(text(&render_with_bidi("שלום עולם", 80, true)), "םלוע םולש");
        assert_eq!(text(&render_with_bidi("שלום עולם", 80, false)), "שלום עולם");
    }

    #[test]
    fn an_ltr_run_inside_rtl_prose_keeps_its_order() {
        assert_eq!(
            text(&render_with_bidi("abc שלום def", 80, true)),
            "abc םולש def"
        );
    }

    #[test]
    fn a_list_bullet_stays_left_and_a_heading_reorders() {
        assert_eq!(text(&render_with_bidi("- שלום", 80, true)), "• םולש");
        assert_eq!(text(&render_with_bidi("# שלום", 80, true)), "םולש");
    }

    #[test]
    fn fenced_code_keeps_logical_order() {
        let rendered = text(&render_with_bidi("```\nשלום\n```", 80, true));
        assert!(rendered.contains("שלום"), "{rendered}");
        assert!(!rendered.contains("םולש"), "{rendered}");
    }

    #[test]
    fn inline_code_stays_a_left_to_right_literal() {
        let lines = render_with_bidi("`שלום` שלום", 80, true);
        let code = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.style.bg == Some(COLORS.code_bg))
            .expect("inline code span");
        assert_eq!(code.content.as_ref(), "שלום");
        assert!(text(&lines).contains("םולש"), "{}", text(&lines));
    }

    #[test]
    fn a_url_stays_one_left_to_right_literal() {
        let rendered = text(&render_with_bidi("שלום https://example.com/a", 80, true));
        assert!(rendered.contains("https://example.com/a"), "{rendered}");
    }

    #[test]
    fn a_table_reorders_rtl_cells_without_moving_columns() {
        let input =
            "| Name | Value |\n| --- | --- |\n| שלום | abc |\n| `שלום` | https://example.com |";
        let lines = render_with_bidi(input, 80, true);
        let rendered = text(&lines);
        let header = rendered.lines().next().expect("header");
        assert!(
            header.find("Name").unwrap() < header.find("Value").unwrap(),
            "columns keep their order: {rendered}"
        );
        let first_row = rendered
            .lines()
            .find(|line| line.contains("abc"))
            .expect("first data row");
        assert!(first_row.contains("םולש"), "{first_row}");
        assert!(!first_row.contains("שלום"), "{first_row}");
        let code = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.style.bg == Some(COLORS.code_bg))
            .expect("inline code span");
        assert_eq!(code.content.as_ref(), "שלום");
        assert!(rendered.contains("https://example.com"), "{rendered}");
    }

    #[test]
    fn a_narrow_table_fallback_reorders_rtl_values() {
        let input = "| N | V |\n| --- | --- |\n| שלום | abc |";
        let on = text(&render_with_bidi(input, 8, true));
        assert!(on.contains("N:"), "{on}");
        assert!(on.contains("םולש"), "{on}");
        assert!(!on.contains("שלום"), "{on}");
        let off = text(&render_with_bidi(input, 8, false));
        assert!(off.contains("שלום"), "{off}");
    }

    #[test]
    fn a_bidi_control_character_refuses_the_pass() {
        let input = "שלום \u{202E}abc";
        assert_eq!(text(&render_with_bidi(input, 80, true)), input);
    }

    #[test]
    fn an_ltr_paragraph_is_unchanged_with_the_pass_on() {
        assert_eq!(
            text(&render_with_bidi("plain text", 80, true)),
            "plain text"
        );
    }

    #[test]
    fn bidi_copy_keeps_logical_text_and_maps_visual_columns() {
        let doc = render_document_with_bidi("שלום עולם", 80, true);
        assert_eq!(text(&doc.lines), "םלוע םולש");
        assert_eq!(doc.copy[0].logical, "שלום עולם");
        assert_eq!(doc.copy[0].selected(0, 9), "שלום עולם");
        assert_eq!(
            doc.copy[0].selected(0, 4),
            "עולם",
            "a visual RTL run must map back to logical order"
        );

        let off = render_document_with_bidi("שלום עולם", 80, false);
        assert_eq!(off.copy[0].logical, "שלום עולם");
        assert!(off.copy[0].visual_to_logical.is_none());
    }

    #[test]
    fn a_list_prefix_stays_left_and_copy_remains_logical() {
        let doc = render_document_with_bidi("- שלום", 80, true);
        assert_eq!(text(&doc.lines), "• םולש");
        assert_eq!(doc.copy[0].logical, "• שלום");
        assert_eq!(doc.copy[0].selected(0, 6), "• שלום");
        let indented = doc.copy[0].indented(2);
        assert_eq!(indented.logical, "  • שלום");
        assert_eq!(indented.selected(0, 8), "  • שלום");
    }

    #[test]
    fn a_wrapped_paragraph_keeps_its_rtl_base_direction_on_ltr_rows() {
        let doc = render_document_with_bidi("שלום עולם abc.", 10, true);
        assert_eq!(text(&doc.lines), "םלוע םולש\n.abc");
        assert_eq!(doc.copy[1].logical, "abc.");
        assert_eq!(doc.copy[1].selected(0, 4), "abc.");
        let off = render_document_with_bidi("שלום עולם abc.", 10, false);
        assert_eq!(text(&off.lines), "שלום עולם\nabc.");
    }

    #[test]
    fn a_wrapped_url_fragment_keeps_its_identity_and_paragraph_direction() {
        let doc = render_document_with_bidi("שלום https://example.com/path/abc עולם", 22, true);
        assert_eq!(
            text(&doc.lines),
            "םולש\nhttps://example.com/pa\nםלוע th/abc"
        );
        assert_eq!(doc.copy[2].logical, "th/abc עולם");
        assert_eq!(doc.copy[2].selected(0, 11), "th/abc עולם");
    }

    #[test]
    fn url_mask_tracks_balanced_parentheses_and_trailing_punctuation() {
        let chars = "https://example.com/Foo_(bar))."
            .chars()
            .collect::<Vec<_>>();
        let mask = url_mask(&chars);
        let inside = "https://example.com/Foo_(bar)".chars().count();
        assert!(mask[..inside].iter().all(|masked| *masked));
        assert!(
            !mask[inside],
            "an unmatched close parenthesis is sentence punctuation"
        );
        assert!(
            !mask[inside + 1],
            "a trailing period is sentence punctuation"
        );
    }

    #[test]
    fn an_arabic_letter_mark_refuses_the_pass() {
        let input = "שלום \u{061C}abc";
        assert_eq!(text(&render_with_bidi(input, 80, true)), input);
    }

    #[test]
    fn an_sgr_colored_paragraph_is_reordered_and_keeps_its_color() {
        let input = "\x1b[31mשלום עולם\x1b[0m";
        let doc = render_document_with_bidi(input, 80, true);
        assert_eq!(text(&doc.lines), "םלוע םולש");
        assert_eq!(doc.copy[0].logical, "שלום עולם");
        assert!(doc.lines[0]
            .spans
            .iter()
            .any(|span| span.style.fg == Some(Color::Red)));
    }

    #[test]
    fn table_cell_copy_keeps_logical_order() {
        let input = "| N | V |\n| --- | --- |\n| שלום | abc |";
        let doc = render_document_with_bidi(input, 80, true);
        let copy = doc
            .copy
            .iter()
            .find(|copy| copy.logical.contains("שלום"))
            .expect("RTL table row copy");
        assert_eq!(copy.selected(0, copy.logical.chars().count()), copy.logical);

        let narrow = render_document_with_bidi(input, 8, true);
        let copy = narrow
            .copy
            .iter()
            .find(|copy| copy.logical.contains("שלום"))
            .expect("narrow RTL table row copy");
        assert_eq!(copy.selected(0, copy.logical.chars().count()), copy.logical);
    }
}
