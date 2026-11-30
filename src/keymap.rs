//! User-remappable global keys.
//!
//! Three global actions are rebindable in this slice. Bindings are limited to
//! `ctrl+<letter>` so a rebind cannot steal Enter, Esc, arrows, or the Alt
//! shortcuts that the TUI already reserves.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Ctrl+letters already owned by a fixed TUI shortcut. The two rebindable
/// actions may exchange `t` and `k` with each other, but no action may take one
/// of these.
const RESERVED: [char; 6] = ['c', 'g', 'j', 'o', 'u', 'y'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    letter: char,
}

impl Binding {
    pub fn ctrl(letter: char) -> Option<Binding> {
        let letter = letter.to_ascii_lowercase();
        if letter.is_ascii_lowercase() && !RESERVED.contains(&letter) {
            Some(Binding { letter })
        } else {
            None
        }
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

    pub fn matches(self, key: &KeyEvent) -> bool {
        key.code == KeyCode::Char(self.letter)
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keymap {
    pub expand_diffs: Binding,
    pub command_palette: Binding,
    pub open_terminal: Binding,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            expand_diffs: Binding { letter: 't' },
            command_palette: Binding { letter: 'k' },
            open_terminal: Binding { letter: 'b' },
        }
    }
}

impl Keymap {
    pub fn action_for(&self, key: &KeyEvent) -> Option<&'static str> {
        if self.expand_diffs.matches(key) {
            Some("expand_diffs")
        } else if self.command_palette.matches(key) {
            Some("command_palette")
        } else if self.open_terminal.matches(key) {
            Some("open_terminal")
        } else {
            None
        }
    }

    pub fn binding(&self, action: &str) -> Option<Binding> {
        match action {
            "expand_diffs" => Some(self.expand_diffs),
            "command_palette" => Some(self.command_palette),
            "open_terminal" => Some(self.open_terminal),
            _ => None,
        }
    }

    /// Applies one change without mutating the keymap on error. Other actions
    /// keep their binding, so two defaults may be swapped.
    pub fn with_binding(&self, action: &str, binding: Binding) -> Result<Keymap, String> {
        let mut next = *self;
        match action {
            "expand_diffs" => next.expand_diffs = binding,
            "command_palette" => next.command_palette = binding,
            "open_terminal" => next.open_terminal = binding,
            _ => return Err(format!("unknown keymap action {action}")),
        }
        if let Some(binding) = next.duplicate() {
            return Err(format!(
                "{} is already bound to another action",
                binding.label()
            ));
        }
        Ok(next)
    }

    fn duplicate(self) -> Option<Binding> {
        let [first, second, third] = [self.expand_diffs, self.command_palette, self.open_terminal];
        if first == second || first == third {
            Some(first)
        } else if second == third {
            Some(second)
        } else {
            None
        }
    }
}

/// Parses a `keymap` config map over the defaults. An unknown action name is
/// ignored so a newer config survives an older binary. An invalid or duplicate
/// binding returns an error; the caller keeps the defaults and shows it.
pub fn from_config(config: &BTreeMap<String, String>) -> Result<Keymap, String> {
    let mut keymap = Keymap::default();
    let mut known = false;
    let mut open_terminal_configured = false;
    for (action, spec) in config {
        if !matches!(
            action.as_str(),
            "expand_diffs" | "command_palette" | "open_terminal"
        ) {
            continue;
        }
        known = true;
        let Some(binding) = Binding::parse(spec) else {
            return Err(format!(
                "keymap.{action} must be ctrl+<letter> using a free letter, got {spec:?}"
            ));
        };
        match action.as_str() {
            "expand_diffs" => keymap.expand_diffs = binding,
            "command_palette" => keymap.command_palette = binding,
            "open_terminal" => {
                keymap.open_terminal = binding;
                open_terminal_configured = true;
            }
            _ => {}
        }
    }
    if !open_terminal_configured
        && (keymap.open_terminal == keymap.expand_diffs
            || keymap.open_terminal == keymap.command_palette)
    {
        keymap.open_terminal =
            free_open_terminal_binding(keymap.expand_diffs, keymap.command_palette).ok_or_else(
                || "no free default key for open_terminal; set keymap.open_terminal".to_string(),
            )?;
    }
    if known {
        if let Some(binding) = keymap.duplicate() {
            return Err(format!(
                "{} is bound to more than one action",
                binding.label()
            ));
        }
    }
    Ok(keymap)
}

/// Loads the config map and resolves it. A malformed config or keymap returns
/// the defaults plus one message for the picker; startup never fails on it.
pub fn load(home: &std::path::Path) -> (Keymap, Option<String>) {
    let file = crate::config::load_config_file(home).unwrap_or_default();
    match from_config(&file.keymap) {
        Ok(keymap) => (keymap, None),
        Err(error) => (Keymap::default(), Some(error)),
    }
}

fn free_open_terminal_binding(expand: Binding, palette: Binding) -> Option<Binding> {
    [
        'b', 'e', 'f', 'h', 'i', 'l', 'm', 'n', 'p', 'q', 'r', 's', 'v', 'w', 'x', 'z',
    ]
    .into_iter()
    .filter_map(Binding::ctrl)
    .find(|binding| *binding != expand && *binding != palette)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_documented_keys() {
        let keymap = Keymap::default();
        assert_eq!(keymap.expand_diffs.spec(), "ctrl+t");
        assert_eq!(keymap.command_palette.spec(), "ctrl+k");
        assert_eq!(keymap.open_terminal.spec(), "ctrl+b");
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Some("expand_diffs")
        );
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            Some("command_palette")
        );
        assert_eq!(
            keymap.action_for(&KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)),
            Some("open_terminal")
        );
    }

    #[test]
    fn an_older_config_keeps_ctrl_b_for_its_existing_action() {
        let config = BTreeMap::from([("expand_diffs".to_string(), "ctrl+b".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(keymap.expand_diffs.spec(), "ctrl+b");
        assert_eq!(keymap.open_terminal.spec(), "ctrl+e");
    }

    #[test]
    fn open_terminal_binds_to_ctrl_b_and_can_move() {
        let config = BTreeMap::from([("open_terminal".to_string(), "ctrl+x".to_string())]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(keymap.open_terminal.spec(), "ctrl+x");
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
    fn config_overrides_defaults_and_swaps_are_allowed() {
        let config = BTreeMap::from([
            ("expand_diffs".to_string(), "ctrl+k".to_string()),
            ("command_palette".to_string(), "ctrl+t".to_string()),
            ("future_action".to_string(), "ctrl+z".to_string()),
        ]);
        let keymap = from_config(&config).unwrap();
        assert_eq!(keymap.expand_diffs.spec(), "ctrl+k");
        assert_eq!(keymap.command_palette.spec(), "ctrl+t");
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
    fn load_reads_a_config_and_falls_back_to_defaults() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"expand_diffs":"ctrl+x"}}"#,
        )
        .unwrap();
        let (keymap, error) = load(home.path());
        assert_eq!(keymap.expand_diffs.spec(), "ctrl+x");
        assert!(error.is_none());

        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"expand_diffs":"ctrl+c"}}"#,
        )
        .unwrap();
        let (keymap, error) = load(home.path());
        assert_eq!(keymap.expand_diffs.spec(), "ctrl+t");
        assert!(error.unwrap().contains("ctrl+<letter>"));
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
