//! User-remappable global keys.
//!
//! Seven global actions are rebindable: diff expansion, the command palette,
//! the terminal pane, the model picker, the harness switch picker, the thread
//! picker, and a new thread. Bindings are limited to `ctrl+<letter>` so a
//! rebind cannot steal Enter, Esc, arrows, or the Alt shortcuts that the TUI
//! already reserves.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Ctrl+letters already owned by a fixed TUI shortcut. Rebindable actions may
/// exchange other letters with each other, but no action may take one of these.
const RESERVED: [char; 6] = ['c', 'g', 'j', 'o', 'u', 'y'];

/// The stable names used by `config.json` and the picker.
pub const ACTIONS: [&str; 7] = [
    "expand_diffs",
    "command_palette",
    "open_terminal",
    "open_model",
    "open_switch",
    "open_threads",
    "new_thread",
];

const DEFAULT_BINDINGS: [char; 7] = ['t', 'k', 'b', 'p', 'e', 'r', 'n'];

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
    bindings: [Binding; ACTIONS.len()],
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            bindings: DEFAULT_BINDINGS.map(|letter| Binding { letter }),
        }
    }
}

impl Keymap {
    pub fn action_for(&self, key: &KeyEvent) -> Option<&'static str> {
        self.bindings
            .iter()
            .position(|binding| binding.matches(key))
            .map(|index| ACTIONS[index])
    }

    pub fn binding(&self, action: &str) -> Option<Binding> {
        ACTIONS
            .iter()
            .position(|name| *name == action)
            .map(|index| self.bindings[index])
    }

    /// Applies one change without mutating the keymap on error. Other actions
    /// keep their binding, so two defaults may be swapped.
    pub fn with_binding(&self, action: &str, binding: Binding) -> Result<Keymap, String> {
        let index = ACTIONS
            .iter()
            .position(|name| *name == action)
            .ok_or_else(|| format!("unknown keymap action {action}"))?;
        let mut next = *self;
        next.bindings[index] = binding;
        if let Some(binding) = next.duplicate() {
            return Err(format!(
                "{} is already bound to another action",
                binding.label()
            ));
        }
        Ok(next)
    }

    fn duplicate(self) -> Option<Binding> {
        for first in 0..self.bindings.len() {
            for second in (first + 1)..self.bindings.len() {
                if self.bindings[first] == self.bindings[second] {
                    return Some(self.bindings[first]);
                }
            }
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
    // binding always wins over an unconfigured default.
    for index in 0..ACTIONS.len() {
        if bindings[index].is_some() {
            continue;
        }
        let preferred = Binding {
            letter: DEFAULT_BINDINGS[index],
        };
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
    let keymap = Keymap {
        bindings: bindings.map(|binding| binding.expect("every keymap action is assigned")),
    };
    if let Some(binding) = keymap.duplicate() {
        return Err(format!(
            "{} is bound to more than one action",
            binding.label()
        ));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(keymap: &Keymap, action: &str) -> String {
        keymap.binding(action).unwrap().spec()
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
        let (keymap, error) = load(home.path());
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+x");
        assert!(error.is_none());

        std::fs::write(
            crate::config::config_path(home.path()),
            r#"{"keymap":{"expand_diffs":"ctrl+c"}}"#,
        )
        .unwrap();
        let (keymap, error) = load(home.path());
        assert_eq!(spec(&keymap, "expand_diffs"), "ctrl+t");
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
