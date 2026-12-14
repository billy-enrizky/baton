//! Keeps a held activation key from acting twice across a view change.
//!
//! A terminal without enhanced key reporting sends a held key as repeated
//! presses. When the first press opens or closes a view, the next press can
//! land on the new view and confirm something the user never aimed at. The
//! guard blocks the same key for a short window after a transition; any other
//! key, or the window expiring, ends it.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// How long one key stays blocked after it changed the view.
pub const TRANSITION_GUARD: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug)]
pub struct KeyGuard {
    code: KeyCode,
    modifiers: KeyModifiers,
    until: Instant,
    active: bool,
}

impl KeyGuard {
    pub fn arm(key: KeyEvent, now: Instant) -> Self {
        Self {
            code: key.code,
            modifiers: key.modifiers,
            until: now + TRANSITION_GUARD,
            active: true,
        }
    }

    /// True when this event is the held activation key and must not act.
    /// A suppressed press extends the window so a held key cannot slip in as
    /// soon as the first window elapses.
    pub fn suppresses(&mut self, key: KeyEvent, kind: KeyEventKind, now: Instant) -> bool {
        if !self.active {
            return false;
        }
        if !self.matches(key) {
            if matches!(kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                self.active = false;
            }
            return false;
        }
        if kind == KeyEventKind::Release {
            self.active = false;
            return false;
        }
        if now >= self.until {
            return false;
        }
        self.until = now + TRANSITION_GUARD;
        true
    }

    fn matches(&self, key: KeyEvent) -> bool {
        self.code == key.code && self.modifiers == key.modifiers
    }
}

/// Interrupt must always reach the app, even inside a guarded window.
pub fn is_interrupt(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::empty())
    }

    #[test]
    fn the_same_key_inside_the_window_is_suppressed() {
        let start = Instant::now();
        let enter = key(KeyCode::Enter);
        let mut guard = KeyGuard::arm(enter, start);
        assert!(guard.suppresses(
            enter,
            KeyEventKind::Press,
            start + Duration::from_millis(90)
        ));
    }

    #[test]
    fn the_window_expires_and_another_key_ends_it() {
        let start = Instant::now();
        let enter = key(KeyCode::Enter);
        let mut guard = KeyGuard::arm(enter, start);
        assert!(!guard.suppresses(
            key(KeyCode::Char('x')),
            KeyEventKind::Press,
            start + Duration::from_millis(90)
        ));
        assert!(!guard.suppresses(
            enter,
            KeyEventKind::Press,
            start + Duration::from_millis(90)
        ));
        let mut guard = KeyGuard::arm(enter, start);
        assert!(!guard.suppresses(enter, KeyEventKind::Press, start + TRANSITION_GUARD));
    }

    #[test]
    fn a_release_ends_the_guard() {
        let start = Instant::now();
        let enter = key(KeyCode::Enter);
        let mut guard = KeyGuard::arm(enter, start);
        assert!(!guard.suppresses(
            enter,
            KeyEventKind::Release,
            start + Duration::from_millis(50)
        ));
        assert!(!guard.suppresses(
            enter,
            KeyEventKind::Press,
            start + Duration::from_millis(90)
        ));
    }

    #[test]
    fn a_suppressed_press_extends_the_window() {
        let start = Instant::now();
        let enter = key(KeyCode::Enter);
        let mut guard = KeyGuard::arm(enter, start);
        assert!(guard.suppresses(
            enter,
            KeyEventKind::Press,
            start + Duration::from_millis(900)
        ));
        assert!(guard.suppresses(
            enter,
            KeyEventKind::Press,
            start + Duration::from_millis(1800)
        ));
    }

    #[test]
    fn interrupt_is_never_an_activation_key() {
        assert!(is_interrupt(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_interrupt(key(KeyCode::Enter)));
    }
}
