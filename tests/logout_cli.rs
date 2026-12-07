#![cfg(unix)]

use baton::store::{BatonStore, NewThread};
use baton::types::ProviderId;
use std::process::Command;

fn baton(home: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_baton"));
    command.env("BATON_HOME", home);
    command
}

#[cfg(unix)]
fn fake_codex(home: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let codex = bin.join("codex");
    std::fs::write(&codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn logout_clears_every_stored_session_for_the_provider() {
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("baton.sqlite");
    {
        let store = BatonStore::open(&db).unwrap();
        let new_thread = |title: &str| {
            store
                .create_thread(NewThread {
                    title: title.into(),
                    cwd: "/tmp/project".into(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                })
                .unwrap()
        };
        let first = new_thread("one");
        let second = new_thread("two");
        store
            .upsert_provider_session(&first.id, ProviderId::Codex, "codex-1", None, None)
            .unwrap();
        store
            .upsert_provider_session(&second.id, ProviderId::Codex, "codex-2", None, None)
            .unwrap();
        store
            .upsert_provider_session(&first.id, ProviderId::Claude, "claude-1", None, None)
            .unwrap();
    }

    let bin = fake_codex(home.path());
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = baton(home.path())
        .env("PATH", path)
        .args(["logout", "codex"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("cleared 2 stored codex sessions"),
        "{stdout}"
    );

    let store = BatonStore::open(&db).unwrap();
    let threads = store.list_threads(None).unwrap();
    assert!(threads.iter().all(|thread| store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .is_none()));
    let claude = threads
        .into_iter()
        .find_map(|thread| {
            store
                .get_provider_session(&thread.id, ProviderId::Claude)
                .unwrap()
        })
        .expect("the other provider keeps its session");
    assert_eq!(claude.native_session_id, "claude-1");
}
