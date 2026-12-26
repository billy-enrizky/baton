use std::borrow::Cow;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::{is_nfkc, UnicodeNormalization};
use unicode_segmentation::UnicodeSegmentation;

/// Folds search text the way the T3 thread filter does: lowercase, compatibility
/// normalize so Thai and Lao SARA AM and ligatures share a spelling, then strip
/// Latin diacritics while leaving marks on other scripts intact.
pub fn fold_search_text(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let special = text
        .chars()
        .any(|character| latin_fold(character).is_some());
    let source = if special {
        let mut mapped = String::with_capacity(text.len());
        for character in text.chars() {
            match latin_fold(character) {
                Some(folded) => mapped.push_str(folded),
                None => mapped.push(character),
            }
        }
        Cow::Owned(mapped)
    } else {
        Cow::Borrowed(text)
    };
    // NFKC can surface characters that lowercase mapping missed, such as
    // double-struck capitals, and lowercasing can surface new NFKC work, so
    // repeat both until the text stops changing.
    let mut normalized = source;
    if normalized.chars().any(char::is_uppercase) || !is_nfkc(&normalized) {
        let mut owned = normalized.into_owned();
        loop {
            let lowered = owned.to_lowercase();
            let next: String = lowered.nfkc().collect();
            if next == owned {
                break;
            }
            owned = next;
        }
        normalized = Cow::Owned(owned);
    }
    let mut out = String::with_capacity(normalized.len());
    let mut characters = normalized.chars().peekable();
    while let Some(character) = characters.next() {
        if !is_latin_base(character) {
            push_folded(&mut out, character);
            continue;
        }
        let mut marks = String::new();
        while let Some(&next) = characters.peek() {
            if next.is_ascii() || !is_combining_mark(next) {
                break;
            }
            marks.push(next);
            characters.next();
        }
        if character.is_ascii() && marks.is_empty() {
            push_folded(&mut out, character);
        } else if marks.is_empty() {
            for folded in std::iter::once(character).nfkd() {
                if !is_stripped_accent(folded) {
                    push_mapped(&mut out, folded);
                }
            }
        } else {
            for folded in std::iter::once(character).chain(marks.chars()).nfkd() {
                if !is_stripped_accent(folded) {
                    push_mapped(&mut out, folded);
                }
            }
        }
    }
    out
}

/// Whether `folded_query` appears in `haystack` under the same folding rules.
pub fn contains_folded(haystack: &str, folded_query: &str) -> bool {
    if folded_query.is_empty() {
        return false;
    }
    if haystack.is_ascii() {
        return folded_query.is_ascii()
            && ascii_contains_ignore_case(haystack.as_bytes(), folded_query.as_bytes());
    }
    fold_search_text(haystack).contains(folded_query)
}

/// The first folded match of `query` in `haystack` as original byte offsets.
pub fn find_folded(haystack: &str, query: &str) -> Option<(usize, usize)> {
    let folded_query = fold_search_text(query);
    find_folded_parts(haystack, &folded_query)
}

/// `find_folded` with a query already passed through [`fold_search_text`].
pub fn find_folded_parts(haystack: &str, folded_query: &str) -> Option<(usize, usize)> {
    if folded_query.is_empty() {
        return None;
    }
    if haystack.is_ascii() {
        if !folded_query.is_ascii() {
            return None;
        }
        let needle = folded_query.as_bytes();
        return haystack
            .as_bytes()
            .windows(needle.len())
            .position(|window| window.eq_ignore_ascii_case(needle))
            .map(|start| (start, start + needle.len()));
    }
    let whole = fold_search_text(haystack);
    let start = whole.find(folded_query)?;
    let end = start + folded_query.len();
    let graphemes: Vec<(usize, usize)> = haystack
        .grapheme_indices(true)
        .map(|(original_start, grapheme)| (original_start, original_start + grapheme.len()))
        .collect();
    let mut spans: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(graphemes.len());
    let mut index = 0;
    let mut folded_len = 0;
    while index < graphemes.len() {
        let boundary = graphemes[index].0;
        let max = (index + MAX_GRAPHEME_MERGE).min(graphemes.len());
        let mut committed = false;
        for next in index + 1..=max {
            let piece = fold_search_text(&haystack[boundary..graphemes[next - 1].1]);
            if piece.is_empty() {
                if next == index + 1 {
                    index = next;
                    committed = true;
                    break;
                }
                continue;
            }
            // Per-grapheme folding matches the whole-string fold except where
            // compatibility normalization composes across grapheme boundaries,
            // such as ㄱ followed by ㅏ becoming 가, so widen until the folded
            // span matches the whole-string fold at this offset.
            if whole[folded_len..].starts_with(&piece) {
                let next_len = folded_len + piece.len();
                spans.push((folded_len, next_len, boundary, graphemes[next - 1].1));
                folded_len = next_len;
                index = next;
                committed = true;
                break;
            }
        }
        if !committed {
            return Some((0, haystack.len()));
        }
    }
    if folded_len != whole.len() {
        return Some((0, haystack.len()));
    }
    let first = spans.iter().find(|span| span.1 > start)?;
    let last = spans.iter().rev().find(|span| span.0 < end)?;
    Some((first.2, last.3))
}

pub struct LineMatch<'a> {
    pub line: &'a str,
    pub start: usize,
    pub end: usize,
}

/// The line holding the first folded match, with the match range inside that line.
pub fn matching_line<'a>(text: &'a str, folded_query: &str) -> Option<LineMatch<'a>> {
    let (match_start, match_end) = find_folded_parts(text, folded_query)?;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if match_start < offset + raw.len() {
            if let Some((start, end)) = find_folded_parts(line, folded_query) {
                return Some(LineMatch { line, start, end });
            }
            let start =
                floor_char_boundary(line, match_start.saturating_sub(offset).min(line.len()));
            let end = ceil_char_boundary(
                line,
                match_end.saturating_sub(offset).min(line.len()).max(start),
            );
            return Some(LineMatch { line, start, end });
        }
        offset += raw.len();
    }
    None
}

/// A byte range around `match_start..match_end` that starts and ends on a whole
/// grapheme cluster and counts `lead` and `trail` clusters outside the match.
pub fn context_window(
    line: &str,
    match_start: usize,
    match_end: usize,
    lead: usize,
    trail: usize,
) -> (usize, usize) {
    let clusters = merged_clusters(line);
    if clusters.is_empty() {
        return (0, 0);
    }
    let first = clusters
        .iter()
        .position(|&(_, end)| end > match_start)
        .unwrap_or(clusters.len() - 1);
    let last = clusters
        .iter()
        .rposition(|&(start, _)| start < match_end)
        .unwrap_or(first)
        .max(first);
    let start_index = first.saturating_sub(lead);
    let end_index = (last + 1 + trail).min(clusters.len());
    (clusters[start_index].0, clusters[end_index - 1].1)
}

fn push_folded(out: &mut String, character: char) {
    out.push(if character == 'ς' { 'σ' } else { character });
}

fn push_mapped(out: &mut String, character: char) {
    match latin_fold(character) {
        Some(folded) => out.push_str(folded),
        None => push_folded(out, character),
    }
}

fn is_stripped_accent(character: char) -> bool {
    ('\u{0300}'..='\u{036F}').contains(&character)
}

fn is_latin_base(character: char) -> bool {
    matches!(
        character,
        'a'..='z'
            | '\u{00AA}'
            | '\u{00BA}'
            | '\u{00C0}'..='\u{02B8}'
            | '\u{1D00}'..='\u{1D7F}'
            | '\u{1E00}'..='\u{1EFF}'
            | '\u{2C60}'..='\u{2C7F}'
            | '\u{A720}'..='\u{A7FF}'
            | '\u{AB30}'..='\u{AB6F}'
            | '\u{FB00}'..='\u{FB06}'
            | '\u{FF21}'..='\u{FF3A}'
            | '\u{FF41}'..='\u{FF5A}'
    )
}

fn latin_fold(character: char) -> Option<&'static str> {
    Some(match character {
        'Ŀ' | 'ŀ' | 'Ł' | 'ł' => "l",
        'ŉ' => "n",
        'Đ' | 'đ' | 'Ð' | 'ð' => "d",
        'ß' | 'ẞ' => "ss",
        'Ø' | 'ø' => "o",
        'Æ' | 'æ' => "ae",
        'Œ' | 'œ' => "oe",
        'Þ' | 'þ' => "th",
        'Ħ' | 'ħ' => "h",
        'ı' => "i",
        'ĸ' => "q",
        'Ŋ' | 'ŋ' => "n",
        'Ŧ' | 'ŧ' => "t",
        _ => return None,
    })
}

fn ascii_contains_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index.min(text.len())
}

fn merged_clusters(text: &str) -> Vec<(usize, usize)> {
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.len();
        if let Some(previous) = merged.last_mut() {
            if continues_cluster(text, previous.1) {
                previous.1 = end;
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

// UAX #29 splits NFKC Thai and Lao SARA AM and Sinhala al-lakuna + ZWJ conjuncts;
// a snippet window must keep both whole.
fn continues_cluster(text: &str, boundary: usize) -> bool {
    let Some(next) = text[boundary..].chars().next() else {
        return false;
    };
    let mut before = text[..boundary].chars().rev();
    let Some(previous) = before.next() else {
        return false;
    };
    if (previous == '\u{0E4D}' && next == '\u{0E32}')
        || (previous == '\u{0ECD}' && next == '\u{0EB2}')
    {
        return true;
    }
    if is_sinhala_consonant(next) {
        let Some(second) = before.next() else {
            return false;
        };
        let Some(third) = before.next() else {
            return false;
        };
        return ((previous == '\u{200D}' && second == '\u{0DCA}')
            || (previous == '\u{0DCA}' && second == '\u{200D}'))
            && is_sinhala_consonant(third);
    }
    false
}

fn is_sinhala_consonant(character: char) -> bool {
    ('\u{0D9A}'..='\u{0DC6}').contains(&character)
}

const MAX_GRAPHEME_MERGE: usize = 16;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_search_text_matches_latin_accents_case_and_scripts() {
        assert_eq!(fold_search_text("Café"), "cafe");
        assert_eq!(fold_search_text("TÌM"), "tim");
        assert_eq!(fold_search_text("Straße"), "strasse");
        assert_eq!(fold_search_text("Łódź"), "lodz");
        assert_eq!(fold_search_text("ÆŒÞ"), "aeoeth");
        assert_eq!(fold_search_text("İstanbul"), "istanbul");
        assert_eq!(fold_search_text("ı"), "i");
        assert_eq!(fold_search_text("e\u{0301}"), "e");
        assert_eq!(fold_search_text("ΟΔΟΣ"), "οδοσ");
        assert_eq!(fold_search_text("ς"), "σ");
        assert_eq!(fold_search_text("ﬁle"), "file");
        assert_eq!(fold_search_text("Ａ"), "a");
        assert_eq!(fold_search_text("𝐀"), "a");
        assert_eq!(fold_search_text("ℂ"), "c");
        assert_eq!(fold_search_text("ǣ"), "ae");
        assert_eq!(fold_search_text("ǿ"), "o");
        assert_eq!(fold_search_text("Ǽ"), "ae");
        assert_eq!(
            fold_search_text("ทำ"),
            fold_search_text("ท\u{0E4D}\u{0E32}"),
            "composed and decomposed Thai SARA AM share a spelling"
        );
        assert_eq!(
            fold_search_text("ຳ"),
            fold_search_text("\u{0ECD}\u{0EB2}"),
            "composed and decomposed Lao SARA AM share a spelling"
        );
        assert_eq!(
            fold_search_text("ක්‍ය"),
            "ක්‍ය",
            "Sinhala al-lakuna and ZWJ stay intact"
        );
        for sample in [
            "Café",
            "Straße",
            "ΟΔΟΣ",
            "ทำ",
            "ක්‍ය",
            "re\u{0301}sume\u{0301}",
        ] {
            let folded = fold_search_text(sample);
            assert_eq!(fold_search_text(&folded), folded, "idempotent for {sample}");
        }
    }

    #[test]
    fn contains_folded_handles_ascii_and_multibyte_text() {
        assert!(contains_folded("Café", &fold_search_text("cafe")));
        assert!(contains_folded("CAFE", &fold_search_text("café")));
        assert!(contains_folded("Straße", &fold_search_text("strasse")));
        assert!(contains_folded("done", &fold_search_text("DONE")));
        assert!(!contains_folded("done", &fold_search_text("cafe")));
        assert!(!contains_folded("done", &fold_search_text("καφε")));
        assert!(!contains_folded("Café", ""));
    }

    #[test]
    fn find_folded_maps_a_folded_match_back_to_original_bytes() {
        let haystack = "x Café time";
        let (start, end) = find_folded(haystack, "cafe").unwrap();
        assert_eq!(&haystack[start..end], "Café");

        let haystack = "Straße";
        let (start, end) = find_folded(haystack, "strasse").unwrap();
        assert_eq!(&haystack[start..end], "Straße");

        let haystack = "x ท\u{0E4D}\u{0E32} y";
        let (start, end) = find_folded(haystack, "ทำ").unwrap();
        assert_eq!(&haystack[start..end], "ท\u{0E4D}\u{0E32}");

        let haystack = "x ทำ y";
        let (start, end) = find_folded(haystack, "ท\u{0E4D}\u{0E32}").unwrap();
        assert_eq!(&haystack[start..end], "ทำ");

        let haystack = "x ㄱㅏ y";
        let (start, end) = find_folded(haystack, "가").unwrap();
        assert_eq!(&haystack[start..end], "ㄱㅏ");

        assert_eq!(fold_search_text("ㄱㅏㄴㄷㅏ"), "가ᄂ다");
        assert!(contains_folded("x ㄱㅏ y", &fold_search_text("가")));
        assert!(find_folded("x ㄱㅏ y", "가").is_some());

        let haystack = "x ㄱㅏㄴㄷㅏ y";
        let (start, end) = find_folded(haystack, "가ᄂ다").unwrap();
        assert_eq!(&haystack[start..end], "ㄱㅏㄴㄷㅏ");

        let haystack = "plain ascii";
        let (start, end) = find_folded(haystack, "ASCII").unwrap();
        assert_eq!(&haystack[start..end], "ascii");
    }

    #[test]
    fn matching_line_reports_the_match_inside_its_line() {
        let text = "first line\nsecond Café line\nthird line";
        let found = matching_line(text, &fold_search_text("cafe")).unwrap();
        assert_eq!(found.line, "second Café line");
        assert_eq!(&found.line[found.start..found.end], "Café");

        let text = "one needle\nnext line";
        let found = matching_line(text, &fold_search_text("needle")).unwrap();
        assert_eq!(found.line, "one needle");

        let text = "cross\nline needle";
        let found = matching_line(text, &fold_search_text("cross\nline")).unwrap();
        assert_eq!(found.line, "cross");
        let (start, end) = context_window(found.line, found.start, found.end, 30, 50);
        assert_eq!(&found.line[start..end], "cross");
    }

    #[test]
    fn context_window_stays_on_character_and_cluster_boundaries() {
        let line = format!("{} needle", "é".repeat(40));
        let (match_start, match_end) = find_folded(&line, "needle").unwrap();
        let (start, end) = context_window(&line, match_start, match_end, 30, 50);
        assert!(line.is_char_boundary(start), "start {start} is a boundary");
        assert!(line.is_char_boundary(end), "end {end} is a boundary");
        assert!(line[start..end].contains("needle"));
        assert!(start > 0);

        let thai = format!("{}ทำ{}", "ก".repeat(20), "ข".repeat(20));
        let (match_start, match_end) = find_folded(&thai, "ทำ").unwrap();
        let (start, end) = context_window(&thai, match_start, match_end, 20, 20);
        assert!(
            thai[start..end].contains("ทำ"),
            "the window keeps the SARA AM whole: {:?}",
            &thai[start..end]
        );

        let sinhala = format!("{}ක්‍ය{}", "ක".repeat(20), "ය".repeat(20));
        let query = fold_search_text("ක්‍ය");
        let (match_start, match_end) = find_folded_parts(&sinhala, &query).unwrap();
        let (start, end) = context_window(&sinhala, match_start, match_end, 1, 1);
        assert_eq!(
            &sinhala[start..end],
            "කක්‍යය",
            "the window keeps the Sinhala al-lakuna and ZWJ conjunct whole"
        );
    }
}
