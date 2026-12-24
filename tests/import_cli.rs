use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

fn write_claude_session(projects: &Path, id: &str, content: &str, timestamp: &str, age_secs: u64) {
    fs::create_dir_all(projects).unwrap();
    let path = projects.join(format!("{id}.jsonl"));
    let record = json!({
        "type": "user",
        "sessionId": id,
        "cwd": "/tmp/project",
        "timestamp": timestamp,
        "message": {"role": "user", "content": content}
    });
    fs::write(&path, format!("{record}\n")).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(age_secs))
        .unwrap();
}

fn run_import_with_opencode(root: &Path, args: &[&str], opencode: &Path) -> Output {
    let claude = root.join("claude");
    let codex = root.join("codex");
    let cursor = root.join("cursor");
    let grok = root.join("grok");
    let gemini = root.join("gemini");
    Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "import",
            "--claude-home",
            claude.to_str().unwrap(),
            "--codex-home",
            codex.to_str().unwrap(),
            "--cursor-home",
            cursor.to_str().unwrap(),
            "--grok-home",
            grok.to_str().unwrap(),
        ])
        .args(args)
        .env("BATON_HOME", root.join("baton-home"))
        .env("CURSOR_HOME", &cursor)
        .env("GROK_HOME", &grok)
        .env("GEMINI_HOME", &gemini)
        .env("BATON_OPENCODE_BIN", opencode)
        .env("BATON_TEST_NO_AUTO_IMPORT", "1")
        .output()
        .unwrap()
}

fn run_import(root: &Path, args: &[&str]) -> Output {
    run_import_with_opencode(root, args, &root.join("missing-opencode"))
}

fn last_line(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .last()
        .unwrap_or("")
        .to_string()
}

#[test]
fn import_limit_applies_after_removing_imported_sessions() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("claude").join("projects");
    write_claude_session(
        &projects,
        "newer-session",
        "newer prompt",
        "2026-12-01T12:00:00.000Z",
        60,
    );
    write_claude_session(
        &projects,
        "older-session",
        "older prompt",
        "2026-12-01T10:00:00.000Z",
        120,
    );

    let first = run_import(root.path(), &["--limit", "1"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert!(
        first_stdout.contains("imported claude newer-se"),
        "{first_stdout}"
    );
    assert_eq!(last_line(&first), "imported 1");
    assert!(!first_stdout.contains("skipped"), "{first_stdout}");

    let dry = run_import(root.path(), &["--limit", "1", "--dry-run"]);
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_stdout = String::from_utf8_lossy(&dry.stdout);
    let rows: Vec<&str> = dry_stdout.lines().collect();
    assert_eq!(rows.len(), 1, "{dry_stdout}");
    assert!(rows[0].contains("claude older-se"), "{dry_stdout}");

    let second = run_import(root.path(), &["--limit", "1"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(last_line(&second), "imported 1");
    assert!(
        String::from_utf8_lossy(&second.stdout).contains("imported claude older-se"),
        "{}",
        String::from_utf8_lossy(&second.stdout)
    );

    let third = run_import(root.path(), &["--limit", "1"]);
    assert!(
        third.status.success(),
        "{}",
        String::from_utf8_lossy(&third.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&third.stdout), "imported 0\n");

    let zero_dry = run_import(root.path(), &["--limit", "0", "--dry-run"]);
    assert!(
        zero_dry.status.success(),
        "{}",
        String::from_utf8_lossy(&zero_dry.stderr)
    );
    assert!(
        zero_dry.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&zero_dry.stdout)
    );
}

#[test]
fn import_limit_zero_skips_discovery_and_reports_no_imports() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("claude").join("projects");
    write_claude_session(
        &projects,
        "zero-session",
        "zero prompt",
        "2026-12-01T12:00:00.000Z",
        60,
    );

    let output = run_import(root.path(), &["--limit", "0"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "imported 0\n");

    let dry = run_import(root.path(), &["--limit", "1", "--dry-run"]);
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(
        String::from_utf8_lossy(&dry.stdout).contains("claude zero-se"),
        "{}",
        String::from_utf8_lossy(&dry.stdout)
    );
}

#[cfg(unix)]
#[test]
fn import_reports_a_skipped_session_and_summary() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("fake-opencode");
    fs::write(
        &binary,
        r#"#!/bin/sh
if [ "$1" = "db" ]; then
cat <<'JSON'
[{"id":"ses_fail","title":"Broken export","directory":"/work","model":"{\"id\":\"big-pickle\"}","time_updated":1700000000000}]
JSON
else
exit 1
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

    let output = run_import_with_opencode(root.path(), &["--limit", "1"], &binary);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("skipped opencode ses_fail"), "{stdout}");
    assert_eq!(last_line(&output), "imported 0, skipped 1");
}
