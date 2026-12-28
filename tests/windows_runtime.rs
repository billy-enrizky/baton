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


/// The Windows host is a per-user named pipe. Start the real pipe loop, open
/// it like the native host does, and require a plain ping response.
#[test]
fn the_windows_host_pipe_answers_ping() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    let home = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(baton::store::BatonStore::memory().unwrap()));
    let pipe = baton::serve::socket_path(home.path());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.spawn({
        let store = store.clone();
        let home = home.path().to_path_buf();
        let pipe = pipe.clone();
        async move {
            baton::serve::socket_loop(pipe, store, &home, std::path::Path::new(""), None).await
        }
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pipe)
        {
            Ok(stream) => break stream,
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => panic!("pipe {} never accepted a client: {error}", pipe.display()),
        }
    };
    stream
        .write_all(b"{\"v\":1,\"kind\":\"request\",\"id\":1,\"command\":\"ping\"}\n")
        .unwrap();
    stream.flush().unwrap();
    let mut line = String::new();
    BufReader::new(&mut stream).read_line(&mut line).unwrap();
    let reply: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(reply["result"]["pong"], true, "{reply}");
    server.abort();
}
