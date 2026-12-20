//! Tests that only mean anything on a live Windows session.
//!
//! The Windows cross-check compiles the library with `cargo check`. This file
//! links the same library into a small integration test so the release job can
//! run the platform-gated paths on a Windows runner. The library's own test
//! suite still carries Unix-only test helpers, so it cannot host these yet.

#![cfg(windows)]

/// A Windows session must accept the thread execution-state request that keeps
/// the machine awake for a running turn. `KeepAwake::acquire` disables the
/// guard under `cfg(test)` for unit tests, so only an integration build reaches
/// the real power path.
#[test]
fn the_windows_power_hold_starts_and_stops() {
    std::env::remove_var("BATON_KEEP_AWAKE_COMMAND");
    let guard = baton::keep_awake::KeepAwake::acquire();
    assert!(
        guard.is_held(),
        "a Windows session accepts the execution-state request"
    );
    drop(guard);
}
