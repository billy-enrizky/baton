//! Windows caps a child process environment block, so a PATH beyond the safe
//! size must be fitted before a spawn. The parent PATH stays unchanged: a bare
//! program is resolved with the parent environment before the child env is
//! built, so a tail-PATH CLI is still found and started with a shorter PATH.

pub const WINDOWS_SAFE_PATH_MAX_CHARS: usize = 30_720;

fn path_chars(value: &str) -> usize {
    value.encode_utf16().count()
}

fn joined_chars(segments: &[String]) -> usize {
    let total: usize = segments.iter().map(|segment| path_chars(segment)).sum();
    if segments.len() > 1 {
        total + segments.len() - 1
    } else {
        total
    }
}

fn unquote(segment: &str) -> &str {
    let trimmed = segment.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    }
}

/// The key two spellings of the same directory share: quotes and whitespace
/// removed, separators normalized, trailing separators dropped, lowercased.
fn normalize_segment(segment: &str) -> String {
    let normalized = unquote(segment).replace('/', "\\");
    if normalized.is_empty() {
        return String::new();
    }
    let stripped = normalized.trim_end_matches('\\');
    if stripped.is_empty() {
        return "\\".to_string();
    }
    // `C:` is drive-relative; `C:\` is the drive root.
    if stripped.len() == 2 && stripped.as_bytes()[1] == b':' && stripped != normalized {
        return format!("{stripped}\\").to_lowercase();
    }
    stripped.to_lowercase()
}

#[derive(Clone)]
struct Entry {
    segment: String,
    key: String,
    system: bool,
}

fn drop_from_tail(
    entries: &mut Vec<Entry>,
    max_chars: usize,
    keep: impl Fn(&Entry) -> bool,
) -> usize {
    let mut length = joined_chars(
        &entries
            .iter()
            .map(|entry| entry.segment.clone())
            .collect::<Vec<_>>(),
    );
    for index in (0..entries.len()).rev() {
        if length <= max_chars {
            break;
        }
        if keep(&entries[index]) {
            continue;
        }
        let segment_chars = path_chars(&entries[index].segment);
        length = length.saturating_sub(segment_chars + usize::from(entries.len() > 1));
        entries.remove(index);
    }
    length
}

/// Fits oversized segments under `max_chars` without changing a path that
/// already fits. System directories are kept first; duplicate spellings and
/// empty segments collapse; retained entries keep their original order.
pub fn fit_windows_path_segments(
    segments: &[String],
    max_chars: usize,
    system_root: Option<&str>,
) -> Vec<String> {
    if joined_chars(segments) <= max_chars {
        return segments.to_vec();
    }
    let root = normalize_segment(system_root.unwrap_or("C:\\Windows"));
    let prefix = if root.ends_with('\\') {
        root.clone()
    } else {
        format!("{root}\\")
    };
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for raw in segments {
        let segment = raw.trim().to_string();
        if segment.is_empty() {
            continue;
        }
        let key = normalize_segment(&segment);
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        let system = !root.is_empty() && (key == root || key.starts_with(&prefix));
        entries.push(Entry {
            segment,
            key,
            system,
        });
    }
    let original = entries.clone();
    let mut length = joined_chars(
        &entries
            .iter()
            .map(|entry| entry.segment.clone())
            .collect::<Vec<_>>(),
    );
    if length > max_chars {
        length = drop_from_tail(&mut entries, max_chars, |entry| entry.system);
    }
    if length > max_chars {
        length = drop_from_tail(&mut entries, max_chars, |_| false);
    }
    let mut retained: std::collections::HashSet<String> =
        entries.iter().map(|entry| entry.key.clone()).collect();
    // Refill in original order: system directories first, then user entries.
    for system_pass in [true, false] {
        for entry in &original {
            if retained.contains(&entry.key) || entry.system != system_pass {
                continue;
            }
            let added = path_chars(&entry.segment) + usize::from(!retained.is_empty());
            if length + added <= max_chars {
                retained.insert(entry.key.clone());
                length += added;
            }
        }
    }
    original
        .into_iter()
        .filter(|entry| retained.contains(&entry.key))
        .map(|entry| entry.segment)
        .collect()
}

/// The fitted child PATH, or `None` when the current PATH already fits.
pub fn fitted_windows_path(
    path: &str,
    max_chars: usize,
    system_root: Option<&str>,
) -> Option<String> {
    if path_chars(path) <= max_chars {
        return None;
    }
    let segments: Vec<String> = path.split(';').map(str::to_string).collect();
    Some(fit_windows_path_segments(&segments, max_chars, system_root).join(";"))
}

#[cfg(windows)]
fn fitted_child_path() -> Option<(std::ffi::OsString, std::ffi::OsString)> {
    let mut aliases: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
        .filter(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("path"))
        .collect();
    aliases.sort_by(|left, right| left.0.cmp(&right.0));
    let (key, value) = aliases.first()?;
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(|value| value.to_string_lossy().into_owned());
    let fitted = fitted_windows_path(
        &value.to_string_lossy(),
        WINDOWS_SAFE_PATH_MAX_CHARS,
        root.as_deref(),
    )?;
    Some((key.clone(), std::ffi::OsString::from(fitted)))
}

#[cfg(windows)]
fn path_aliases() -> Vec<std::ffi::OsString> {
    let mut aliases: Vec<std::ffi::OsString> = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_string_lossy().eq_ignore_ascii_case("path"))
        .collect();
    aliases.sort();
    aliases
}

/// Fits the child PATH for a `std::process::Command`. A no-op off Windows.
pub fn bound_windows_child_path_std(command: &mut std::process::Command) {
    #[cfg(windows)]
    if let Some((key, value)) = fitted_child_path() {
        for alias in path_aliases() {
            command.env_remove(alias);
        }
        command.env(key, value);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Fits the child PATH for a `tokio::process::Command`. A no-op off Windows.
pub fn bound_windows_child_path_tokio(command: &mut tokio::process::Command) {
    #[cfg(windows)]
    if let Some((key, value)) = fitted_child_path() {
        for alias in path_aliases() {
            command.env_remove(alias);
        }
        command.env(key, value);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long_path(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("C:\\tools\\package{index}\\bin"))
            .collect()
    }

    #[test]
    fn a_short_path_is_unchanged() {
        let segments = vec!["C:\\Windows\\system32".to_string(), "C:\\tools".to_string()];
        assert_eq!(fit_windows_path_segments(&segments, 200, None), segments);
        assert_eq!(fitted_windows_path("C:\\tools", 200, None), None);
    }

    #[test]
    fn an_over_budget_path_keeps_system_dirs_and_drops_the_tail() {
        let mut segments = vec![
            "C:\\Windows\\system32".to_string(),
            "C:\\Windows".to_string(),
        ];
        segments.extend(long_path(20));
        let fitted = fit_windows_path_segments(&segments, 80, None);
        assert!(joined_chars(&fitted) <= 80, "{fitted:?}");
        assert!(
            fitted.contains(&"C:\\Windows\\system32".to_string()),
            "{fitted:?}"
        );
        assert!(fitted.contains(&"C:\\Windows".to_string()), "{fitted:?}");
        assert!(fitted.len() < segments.len(), "{fitted:?}");
    }

    #[test]
    fn duplicate_quoted_and_slash_spellings_count_once() {
        let segments = vec![
            "C:\\Windows".to_string(),
            "C:\\Pkg".to_string(),
            "\"c:\\pkg\\\\\"".to_string(),
            "C:/PKG".to_string(),
            "C:\\Pkg\\".to_string(),
            "C:\\Windows\\system32".to_string(),
        ];
        let fitted = fit_windows_path_segments(&segments, 40, None);
        assert_eq!(
            fitted,
            vec![
                "C:\\Windows".to_string(),
                "C:\\Pkg".to_string(),
                "C:\\Windows\\system32".to_string()
            ],
            "{fitted:?}"
        );
    }

    #[test]
    fn a_fitted_path_fits_the_budget() {
        let segments = long_path(200);
        let fitted = fit_windows_path_segments(&segments, 500, None);
        assert!(joined_chars(&fitted) <= 500, "{}", joined_chars(&fitted));
        assert!(!fitted.is_empty(), "{fitted:?}");
    }

    #[test]
    fn a_path_at_the_budget_is_unchanged() {
        let path = "C:\\Windows;C:\\tools";
        assert_eq!(
            fitted_windows_path(path, path_chars(path), None),
            None,
            "a path exactly at the budget is not rewritten"
        );
    }

    #[test]
    fn utf16_units_are_the_budget_unit() {
        assert_eq!(path_chars("😀"), 2);
        // 16,000 astral characters are 32,000 UTF-16 units, over the budget,
        // even though a byte count would also be over it; the unit matters
        // for a path with many non-ASCII segments.
        let huge = "😀".repeat(16_000);
        assert!(path_chars(&huge) > WINDOWS_SAFE_PATH_MAX_CHARS);
    }
}
