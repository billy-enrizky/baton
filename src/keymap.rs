//! User-remappable global keys and the fixed composer editing actions.
//!
//! Eight global actions are rebindable: diff expansion, the command palette,
//! the terminal pane, the model picker, the harness switch picker, the thread
//! picker, a new thread, and the Vim composer mode toggle. The toggle is
//! unbound until a user assigns it, like Codex's `toggle_vim_mode`. Bindings
//! are limited to `ctrl+<letter>` so a rebind cannot steal Enter, Esc, arrows,
//! or the Alt shortcuts that the TUI already reserves. The letter can be ASCII
//! or Unicode and folds to lowercase, so `ctrl+В` matches `ctrl+в`. The composer's
//! readline-style editing keys are resolved by one function so the guide and
//! the input path agree.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Ctrl+letters already owned by a fixed TUI shortcut. Rebindable actions may
/// exchange other letters with each other, but no action may take one of these.
const RESERVED: [char; 6] = ['c', 'g', 'j', 'o', 'u', 'y'];

/// The stable names used by `config.json` and the picker.
pub const ACTIONS: [&str; 8] = [
    "expand_diffs",
    "command_palette",
    "open_terminal",
    "open_model",
    "open_switch",
    "open_threads",
    "new_thread",
    "toggle_vim_mode",
];

/// The default chord letter for each action; `None` stays unbound until a
/// user assigns it.
const DEFAULT_BINDINGS: [Option<char>; ACTIONS.len()] = [
    Some('t'),
    Some('k'),
    Some('b'),
    Some('p'),
    Some('e'),
    Some('r'),
    Some('n'),
    None,
];

/// Relocation order for an unconfigured action whose default collides with a
/// configured binding. `e` stays first so an older Ctrl+B config still moves
/// `open_terminal` to Ctrl+E.
const FALLBACK_BINDINGS: [char; 18] = [
    'e', 'f', 'h', 'i', 'l', 'm', 'n', 'p', 'q', 'r', 's', 'v', 'w', 'x', 'z', 'a', 'd', 'b',
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    letter: char,
}

/// Folds one character to a single lowercase letter. A character whose
/// lowercase form is more than one character (`İ`) cannot be a binding.
fn fold_letter(letter: char) -> Option<char> {
    let mut lowered = letter.to_lowercase();
    let first = lowered.next()?;
    lowered.next().is_none().then_some(first)
}

impl Binding {
    pub fn ctrl(letter: char) -> Option<Binding> {
        let letter = fold_letter(letter)?;
        // ASCII keeps the reserved set; a non-ASCII letter cannot collide with
        // a fixed Ctrl shortcut, because those are ASCII.
        let allowed = if letter.is_ascii() {
            letter.is_ascii_lowercase() && !RESERVED.contains(&letter)
        } else {
            letter.is_alphabetic()
        };
        allowed.then_some(Binding { letter })
    }

    pub fn parse(spec: &str) -> Option<Binding> {
        let normalized = spec.trim().to_ascii_lowercase();
        let letter = normalized.strip_prefix("ctrl+")?;
        let mut characters = letter.chars();
        let letter = characters.next()?;
        characters.next().is_none().then(|| Binding::ctrl(letter))?
    }

    pub fn spec(self) -> String {
        format!("ctrl+{}", self.letter)
    }

    pub fn label(self) -> String {
        self.spec()
    }

    /// Reads a key event for capture. Only Ctrl+letter, without Alt, can become
    /// a binding; every other key is left for the picker's own navigation.
    pub fn from_key(key: &KeyEvent) -> Option<Binding> {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            if let KeyCode::Char(letter) = key.code {
                return Binding::ctrl(letter);
            }
        }
        None
    }

    /// True when this binding uses the held modifier. Every binding is
    /// ctrl+<letter>, so only a held Ctrl reaches one.
    pub fn uses(self, modifiers: KeyModifiers) -> bool {
        modifiers.contains(KeyModifiers::CONTROL) && !modifiers.contains(KeyModifiers::ALT)
    }

    pub fn matches(self, key: &KeyEvent) -> bool {
        let letter_matches = matches!(
            key.code,
            KeyCode::Char(letter) if fold_letter(letter) == Some(self.letter)
        );
        letter_matches
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
    }
}

/// Fixed composer editing actions. The global keymap only binds ctrl+letters;
/// these readline-style keys are shared by the composer and the keymap guide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerAction {
    LineStart,
    DeleteWord,
    ClearLine,
    WordLeft,
    WordRight,
}

pub fn composer_action(key: &KeyEvent) -> Option<ComposerAction> {
    let ctrl = key.modifiers == KeyModifiers::CONTROL;
    let alt = key.modifiers == KeyModifiers::ALT;
    match key.code {
        KeyCode::Char('a') if ctrl => Some(ComposerAction::LineStart),
        KeyCode::Char('w') if ctrl => Some(ComposerAction::DeleteWord),
        KeyCode::Char('u') if ctrl => Some(ComposerAction::ClearLine),
        KeyCode::Char('b') if alt => Some(ComposerAction::WordLeft),
        KeyCode::Char('f') if alt => Some(ComposerAction::WordRight),
        _ => None,
    }
}

/// The readline actions a field without a cursor can honor. Line start and
/// word motion need a cursor, so they stay composer-only.
pub fn line_edit_action(key: &KeyEvent) -> Option<ComposerAction> {
    match composer_action(key)? {
        action @ (ComposerAction::DeleteWord | ComposerAction::ClearLine) => Some(action),
        ComposerAction::LineStart | ComposerAction::WordLeft | ComposerAction::WordRight => None,
    }
}

/// Applies a cursorless line action and reports whether the text changed.
/// Every single-line editor calls this so the key definitions live only in
/// [`composer_action`].
pub fn edit_line(action: ComposerAction, value: &mut String) -> bool {
    match action {
        ComposerAction::DeleteWord => {
            let chars: Vec<char> = value.chars().collect();
            let mut start = chars.len();
            while start > 0 && chars[start - 1].is_whitespace() {
                start -= 1;
            }
            while start > 0 && !chars[start - 1].is_whitespace() {
                start -= 1;
            }
            let keep: String = chars[..start].iter().collect();
            let changed = keep != *value;
            *value = keep;
            changed
        }
        ComposerAction::ClearLine => {
            let changed = !value.is_empty();
            value.clear();
            changed
        }
        ComposerAction::LineStart | ComposerAction::WordLeft | ComposerAction::WordRight => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keymap {
    bindings: [Option<Binding>; ACTIONS.len()],
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            bindings: DEFAULT_BINDINGS.map(|letter| letter.map(|letter| Binding { letter })),
        }
    }
}

impl Keymap {
    pub fn action_for(&self, key: &KeyEvent) -> Option<&'static str> {
        self.bindings
            .iter()
            .position(|binding| binding.is_some_and(|binding| binding.matches(key)))
            .map(|index| ACTIONS[index])
    }

    pub fn binding(&self, action: &str) -> Option<Binding> {
        ACTIONS
            .iter()
            .position(|name| *name == action)
            .and_then(|index| self.bindings[index])
    }

    /// Applies one change without mutating the keymap on error. Other actions
    /// keep their binding, so two defaults may be swapped.
    pub fn with_binding(&self, action: &str, binding: Binding) -> Result<Keymap, String> {
        let index = ACTIONS
            .iter()
            .position(|name| *name == action)
            .ok_or_else(|| format!("unknown keymap action {action}"))?;
        let mut next = *self;
        next.bindings[index] = Some(binding);
        if let Some(binding) = next.duplicate() {
            return Err(format!(
                "{} is already bound to another action",
                binding.label()
            ));
        }
        Ok(next)
    }

    fn duplicate(self) -> Option<Binding> {
        let mut seen: Vec<Binding> = Vec::new();
        for binding in self.bindings.into_iter().flatten() {
            if seen.contains(&binding) {
                return Some(binding);
            }
            seen.push(binding);
        }
        None
    }
}

fn free_binding(used: &[Binding]) -> Option<Binding> {
    FALLBACK_BINDINGS
        .into_iter()
        .filter_map(Binding::ctrl)
        .find(|binding| !used.contains(binding))
}

/// Parses a `keymap` config map over the defaults. An unknown action name is
/// ignored so a newer config survives an older binary. An invalid or duplicate
/// binding returns an error; the caller keeps the defaults and shows it. An
/// unconfigured action moves off a collision, so adding an action does not
/// break an older config.
pub fn from_config(config: &BTreeMap<String, String>) -> Result<Keymap, String> {
    let mut bindings: [Option<Binding>; ACTIONS.len()] = [None; ACTIONS.len()];
    let mut known = false;
    for (action, spec) in config {
        let Some(index) = ACTIONS.iter().position(|name| *name == action) else {
            continue;
        };
        known = true;
        let Some(binding) = Binding::parse(spec) else {
            return Err(format!(
                "keymap.{action} must be ctrl+<letter> using a free letter, got {spec:?}"
            ));
        };
        bindings[index] = Some(binding);
    }
    if !known {
        return Ok(Keymap::default());
    }
    // Assign unconfigured defaults in priority order. A higher-priority action
    // keeps its default even when a lower-priority default also wants it; the
    // lower-priority action then takes the first free fallback. An explicit
    // binding always wins over an unconfigured default. An action with no
    // default stays unbound unless the config assigns it.
    for index in 0..ACTIONS.len() {
        if bindings[index].is_some() {
            continue;
        }
        let Some(letter) = DEFAULT_BINDINGS[index] else {
            continue;
        };
        let preferred = Binding { letter };
        let used: Vec<Binding> = bindings.iter().flatten().copied().collect();
        let binding = if used.contains(&preferred) {
            free_binding(&used).ok_or_else(|| {
                format!(
                    "{} collides and no free default key remains; set the keymap actions explicitly",
                    preferred.label()
                )
            })?
        } else {
            preferred
        };
        bindings[index] = Some(binding);
    }
    let keymap = Keymap { bindings };
    if let Some(binding) = keymap.duplicate() {
        return Err(format!(
            "{} is bound to more than one action",
            binding.label()
        ));
    }
    Ok(keymap)
}

/// Resolves the effective keymap from a policy base and the user overrides.
/// The policy map is the starting point, so the user can change one action
/// without repeating the rest.
pub fn resolve(
    base: Option<&BTreeMap<String, String>>,
    overrides: &BTreeMap<String, String>,
) -> Result<Keymap, String> {
    let mut merged = base.cloned().unwrap_or_default();
    merged.extend(
        overrides
            .iter()
            .map(|(action, spec)| (action.clone(), spec.clone())),
    );
    from_config(&merged)
}

/// Loads the effective keymap. A locked policy ignores the user `keymap` map,
/// so a rebind cannot take effect behind a read-only picker. A malformed map
/// returns the defaults plus one message for the picker; startup never fails
/// on it.
pub fn load(
    home: &std::path::Path,
    policy: Option<&crate::policy::LoadedPolicy>,
) -> (Keymap, Option<String>) {
    let file = crate::config::load_config_file(home).unwrap_or_default();
    let base = policy.and_then(|policy| policy.keymap_bindings());
    let locked = policy.is_some_and(|policy| policy.keymap_locked());
    let empty = BTreeMap::new();
    let overrides = if locked { &empty } else { &file.keymap };
    match resolve(base, overrides) {
        Ok(keymap) => (keymap, None),
        // A user override that collides with the policy base must not drop the
        // rest of the base. Report the user error and keep the policy keymap.
        Err(error) if !overrides.is_empty() => match resolve(base, &BTreeMap::new()) {
            Ok(keymap) => (keymap, Some(error)),
            Err(_) => (Keymap::default(), Some(error)),
        },
        Err(error) => (Keymap::default(), Some(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(keymap: &Keymap, action: &str) -> String {
        keymap.binding(action).unwrap().spec()
    }

    #[test]
    fn composer_actions_use_the_readline_keys() {
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            Some(ComposerAction::LineStart)
        );
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            Some(ComposerAction::DeleteWord)
        );
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
            Some(ComposerAction::ClearLine)
        );
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT)),
            Some(ComposerAction::WordLeft)
        );
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT)),
            Some(ComposerAction::WordRight)
        );
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('a'), KeyModifiers::empty())),
            None,
            "a plain letter is text, not an editing action"
        );
        assert_eq!(
            composer_action(&KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)),
            None,
            "ctrl+b remains a global keymap action"
        );
    }

    #[test]
    fn defaults_match_the_documented_keys() {
        let keymap = Keymap::default();
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+t");
        assert_eq!(spec(&keymap, "command_palette"), "ctrl+k");
        assert_eq!(spec(&keymap, "open_terminal"), "ctrl+b");
        assert_eq!(spec(&keymap, "open_model"), "ctrl+p");
        assert_eq!(spec(&keymap, "open_switch"), "ctrl+e");
        assert_eq!(spec(&keymap, "open_threads"), "ctrl+r");
        assert_eq!(spec(&keymap, "new_thread"), "ctrl+n");
        for (action, letter) in [
            ("expand_diffs", 't'),
            ("command_palette", 'k'),
            ("open_terminal", 'b'),
            ("open_model", 'p'),
            ("open_switch", 'e'),
            ("open_threads", 'r'),
            ("new_thread", 'n'),
        ] {
            assert_eq!(
                keymap.action_for(&KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL)),
                Some(action)
            );
        }
        assert_eq!(
            keymap.binding("toggle_vim_mode"),
            None,
            "the Vim mode toggle has no default chord"
        );
    }

    #[test]
    fn toggle_vim_mode_is_unbound_by_default_and_bindable() {
        let config = BTreeMap::from([("toggle_vim_mode".to_string(), "ctrl+x".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(spec(&keymap, "toggle_vim_mode"), "ctrl+x");
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            Some("toggle_vim_mode")
        );
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+t");

        let config = BTreeMap::from([("toggle_vim_mode".to_string(), "ctrl+t".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(spec(&keymap, "toggle_vim_mode"), "ctrl+t");
        assert_ne!(
            spec(&keymap, "expand_diffs"),
            "ctrl+t",
            "an explicit binding displaces the colliding default"
        );
    }

    #[test]
    fn an_older_config_keeps_ctrl_b_for_its_existing_action() {
        let config = BTreeMap::from([("expand_diffs".to_string(), "ctrl+b".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+b");
        assert_eq!(spec(&keymap, "open_terminal"), "ctrl+e");
        assert_eq!(spec(&keymap, "open_switch"), "ctrl+f");
    }

    #[test]
    fn an_unconfigured_default_moves_off_an_explicit_binding() {
        let config = BTreeMap::from([("command_palette".to_string(), "ctrl+p".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(spec(&keymap, "command_palette"), "ctrl+p");
        assert_ne!(spec(&keymap, "open_model"), "ctrl+p");
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            Some("command_palette")
        );
    }

    #[test]
    fn open_terminal_binds_to_ctrl_b_and_can_move() {
        let config = BTreeMap::from([("open_terminal".to_string(), "ctrl+x".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(spec(&keymap, "open_terminal"), "ctrl+x");
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            Some("open_terminal")
        );
        let duplicate = BTreeMap::from([
            ("expand_diffs".to_string(), "ctrl+x".to_string()),
            ("open_terminal".to_string(), "ctrl+x".to_string()),
        ]);
        assert!(from_config(&duplicate).unwrap_err().contains("bound"));
    }

    #[test]
    fn parsing_rejects_reserved_and_malformed_bindings() {
        assert_eq!(Binding::parse("ctrl+x").unwrap().spec(), "ctrl+x");
        assert_eq!(Binding::parse("CTRL+X").unwrap().spec(), "ctrl+x");
        assert!(Binding::parse("ctrl+c").is_none());
        assert!(Binding::parse("ctrl+enter").is_none());
        assert!(Binding::parse("x").is_none());
        assert!(Binding::parse("alt+x").is_none());
        assert!(Binding::parse("ctrl+xx").is_none());
    }

    #[test]
    fn a_unicode_letter_binds_and_matches_case_insensitively() {
        let binding = Binding::parse("ctrl+В").expect("a Cyrillic letter parses");
        assert_eq!(binding.spec(), "ctrl+в");
        assert_eq!(Binding::parse("CTRL+в"), Some(binding));
        assert!(binding.matches(&KeyEvent::new(KeyCode::Char('в'), KeyModifiers::CONTROL)));
        assert!(binding.matches(&KeyEvent::new(KeyCode::Char('В'), KeyModifiers::CONTROL)));
        assert!(!binding.matches(&KeyEvent::new(KeyCode::Char('в'), KeyModifiers::NONE)));
        assert_eq!(
            Binding::from_key(&KeyEvent::new(KeyCode::Char('в'), KeyModifiers::CONTROL)),
            Some(binding)
        );
        let keymap = Keymap::default()
            .with_binding("command_palette", binding)
            .expect("the unicode binding is free");
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('в'), KeyModifiers::CONTROL)),
            Some("command_palette")
        );
        let config = BTreeMap::from([("command_palette".to_string(), "ctrl+в".to_string())]);
        assert_eq!(
            spec(&from_config(&config).unwrap(), "command_palette"),
            "ctrl+в"
        );
    }

    #[test]
    fn a_binding_must_fold_to_one_ascii_or_unicode_letter() {
        assert!(Binding::parse("ctrl+İ").is_none());
        assert!(Binding::parse("ctrl+с").is_some());
        assert!(Binding::parse("ctrl+С").is_some());
        assert!(Binding::parse("ctrl+1").is_none());
        assert!(Binding::parse("ctrl+!").is_none());
        assert!(Binding::parse("ctrl+в!").is_none());
        assert!(Binding::parse("ctrl+c").is_none());
    }

    #[test]
    fn config_overrides_defaults_and_swaps_are_allowed() {
        let config = BTreeMap::from([
            ("expand_diffs".to_string(), "ctrl+k".to_string()),
            ("command_palette".to_string(), "ctrl+t".to_string()),
            ("future_action".to_string(), "ctrl+z".to_string()),
        ]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+k");
        assert_eq!(spec(&keymap, "command_palette"), "ctrl+t");
    }

    #[test]
    fn duplicate_and_invalid_configs_are_rejected() {
        let duplicate = BTreeMap::from([
            ("expand_diffs".to_string(), "ctrl+x".to_string()),
            ("command_palette".to_string(), "ctrl+x".to_string()),
        ]);
        assert!(from_config(&duplicate).unwrap_err().contains("bound"));
        let invalid = BTreeMap::from([("expand_diffs".to_string(), "ctrl+c".to_string())]);
        assert!(from_config(&invalid).unwrap_err().contains("ctrl+<letter>"));
    }

    #[test]
    fn with_binding_rejects_a_taken_key_and_unknown_action() {
        let keymap = Keymap::default();
        let error = keymap
            .with_binding("open_model", Binding::ctrl('t').unwrap())
            .unwrap_err();
        assert!(error.contains("already bound"), "{error}");
        let error = keymap
            .with_binding("future_action", Binding::ctrl('a').unwrap())
            .unwrap_err();
        assert!(error.contains("unknown keymap action"), "{error}");
    }

    #[test]
    fn load_reads_a_config_and_falls_back_to_defaults() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"expand_diffs":"ctrl+x"}}"#,
        )
        .unwrap();
        let (keymap, error) = load(home.path(), None);
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+x");
        assert!(error.is_none());

        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"expand_diffs":"ctrl+c"}}"#,
        )
        .unwrap();
        let (keymap, error) = load(home.path(), None);
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+t");
        assert!(error.unwrap().contains("ctrl+<letter>"));
    }

    fn policy(root: &std::path::Path, body: &str) -> crate::policy::LoadedPolicy {
        let path = root.join("policy.json");
        std::fs::write(&path, body).unwrap();
        crate::policy::load_from(&path).unwrap()
    }

    #[test]
    fn a_locked_policy_supplies_the_bindings_and_ignores_the_user_map() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"expand_diffs":"ctrl+x"}}"#,
        )
        .unwrap();
        let loaded = policy(
            home.path(),
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"locked":true,"bindings":{"expand_diffs":"ctrl+z"}}}}"#,
        );

        let (keymap, error) = load(home.path(), Some(&loaded));

        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+z");
        assert!(error.is_none());
    }

    #[test]
    fn a_colliding_user_override_keeps_the_policy_base_and_reports_the_error() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"command_palette":"ctrl+x"}}"#,
        )
        .unwrap();
        let loaded = policy(
            home.path(),
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"bindings":{"expand_diffs":"ctrl+x"}}}}"#,
        );

        let (keymap, error) = load(home.path(), Some(&loaded));

        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+x");
        assert_eq!(spec(&keymap, "command_palette"), "ctrl+k");
        assert!(error.unwrap().contains("bound"));
    }

    #[test]
    fn an_unlocked_policy_is_a_base_that_a_user_override_can_extend() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"command_palette":"ctrl+v"}}"#,
        )
        .unwrap();
        let loaded = policy(
            home.path(),
            r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"bindings":{"expand_diffs":"ctrl+x"}}}}"#,
        );

        let (keymap, error) = load(home.path(), Some(&loaded));

        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+x");
        assert_eq!(spec(&keymap, "command_palette"), "ctrl+v");
        assert_eq!(spec(&keymap, "open_terminal"), "ctrl+b");
        assert!(error.is_none());
    }

    #[test]
    fn cursorless_line_edits_delete_a_word_or_clear_the_field() {
        let key = |code, modifiers| KeyEvent::new(code, modifiers);
        assert_eq!(
            line_edit_action(&key(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            Some(ComposerAction::DeleteWord)
        );
        assert_eq!(
            line_edit_action(&key(KeyCode::Char('u'), KeyModifiers::CONTROL)),
            Some(ComposerAction::ClearLine)
        );
        assert_eq!(
            line_edit_action(&key(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            None,
            "line start needs a cursor"
        );
        assert_eq!(
            line_edit_action(&key(KeyCode::Char('b'), KeyModifiers::ALT)),
            None,
            "word motion needs a cursor"
        );
        let mut value = "alpha beta gamma".to_string();
        assert!(edit_line(ComposerAction::DeleteWord, &mut value));
        assert_eq!(value, "alpha beta ");
        assert!(edit_line(ComposerAction::DeleteWord, &mut value));
        assert_eq!(value, "alpha ");
        assert!(!edit_line(ComposerAction::LineStart, &mut value));
        assert_eq!(value, "alpha ");
        assert!(edit_line(ComposerAction::ClearLine, &mut value));
        assert_eq!(value, "");
        assert!(!edit_line(ComposerAction::ClearLine, &mut value));
    }

    #[test]
    fn matching_requires_control_without_alt() {
        let keymap = Keymap::default();
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Some("expand_diffs")
        );
        assert_eq!(
            keymap.action_for(&KeyEvent::new(
                KeyCode::Char('t'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            None
        );
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('t'), KeyModifiers::empty())),
            None
        );
    }
}
