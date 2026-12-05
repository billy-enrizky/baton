#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[cfg(unix)]
fn assert_keepalive(lines: &[&str], offset: usize) {
    assert_eq!(lines[offset], "-o");
    assert_eq!(lines[offset + 1], "ServerAliveInterval=15");
    assert_eq!(lines[offset + 2], "-o");
    assert_eq!(lines[offset + 3], "ServerAliveCountMax=3");
}

#[cfg(unix)]
#[test]
fn exec_ssh_runs_ssh_with_the_remote_command_and_forwards_the_exit_code() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let args_path = root.path().join("ssh-args");
    let fake_ssh = bin.join("ssh");
    std::fs::write(
        &fake_ssh,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$BATON_SSH_ARGS\"\nexit 7\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let home = root.path().join("home");
    let ssh_config = root.path().join("ssh-config");
    std::fs::write(&ssh_config, "Host probe-host\n  HostName 127.0.0.1\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["exec", "--ssh", "probe-host", "--json", "say hi"])
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("BATON_HOME", &home)
        .env("BATON_SSH_ARGS", &args_path)
        .env("BATON_SSH_BATON", "remote-baton")
        .env("BATON_SSH_CONFIG", &ssh_config)
        .current_dir(root.path())
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.exists(), "the local proxy must not create a store");
    let recorded = std::fs::read_to_string(&args_path).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(lines.len(), 8, "{recorded}");
    assert_eq!(lines[0], "-F");
    assert_eq!(lines[1], ssh_config.to_str().unwrap());
    assert_keepalive(&lines, 2);
    assert_eq!(lines[6], "probe-host");
    assert!(lines[7].starts_with("remote-baton exec"), "{recorded}");
    assert!(lines[7].contains("--cwd"), "{recorded}");
    assert!(lines[7].contains("--json"), "{recorded}");
    assert!(lines[7].ends_with("'say hi'"), "{recorded}");
}

#[cfg(unix)]
#[test]
fn exec_ssh_reports_a_missing_ssh_client() {
    let root = tempfile::tempdir().unwrap();
    let empty = root.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let home = root.path().join("home");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["exec", "--ssh", "probe-host", "hi"])
        .env("PATH", &empty)
        .env("BATON_HOME", &home)
        .current_dir(root.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot run ssh"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.exists(), "the local proxy must not create a store");
}

#[cfg(unix)]
#[test]
fn exec_ssh_refuses_a_host_that_looks_like_an_option() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["exec", "--ssh=-oProxyCommand=bad", "hi"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("must not start with '-'"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn spawn_ssh_runs_the_remote_spawn_and_forwards_the_exit_code() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let args_path = root.path().join("ssh-args");
    let fake_ssh = bin.join("ssh");
    std::fs::write(
        &fake_ssh,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$BATON_SSH_ARGS\"\nexit 7\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let home = root.path().join("home");
    let ssh_config = root.path().join("ssh-config");
    std::fs::write(&ssh_config, "Host probe-host\n  HostName 127.0.0.1\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["spawn", "--ssh", "probe-host", "--json", "build it"])
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("BATON_HOME", &home)
        .env("BATON_SSH_ARGS", &args_path)
        .env("BATON_SSH_BATON", "remote-baton")
        .env("BATON_SSH_CONFIG", &ssh_config)
        .current_dir(root.path())
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.exists(), "the local proxy must not create a store");
    let recorded = std::fs::read_to_string(&args_path).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(lines.len(), 8, "{recorded}");
    assert_eq!(lines[0], "-F");
    assert_eq!(lines[1], ssh_config.to_str().unwrap());
    assert_keepalive(&lines, 2);
    assert_eq!(lines[6], "probe-host");
    assert!(lines[7].starts_with("remote-baton spawn"), "{recorded}");
    assert!(lines[7].contains("--cwd"), "{recorded}");
    assert!(lines[7].contains("--json"), "{recorded}");
    assert!(lines[7].ends_with("'build it'"), "{recorded}");
}

#[cfg(unix)]
#[test]
fn chat_ssh_runs_ssh_with_a_tty_and_the_remote_command() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let args_path = root.path().join("ssh-args");
    let fake_ssh = bin.join("ssh");
    std::fs::write(
        &fake_ssh,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$BATON_SSH_ARGS\"\nexit 7\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let home = root.path().join("home");
    let ssh_config = root.path().join("ssh-config");
    std::fs::write(&ssh_config, "Host probe-host\n  HostName 127.0.0.1\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["chat", "--ssh", "probe-host"])
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("BATON_HOME", &home)
        .env("BATON_SSH_ARGS", &args_path)
        .env("BATON_SSH_BATON", "remote-baton")
        .env("BATON_SSH_CONFIG", &ssh_config)
        .current_dir(root.path())
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.exists(), "the local proxy must not create a store");
    let recorded = std::fs::read_to_string(&args_path).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(lines.len(), 9, "{recorded}");
    assert_eq!(lines[0], "-t");
    assert_eq!(lines[1], "-F");
    assert_eq!(lines[2], ssh_config.to_str().unwrap());
    assert_keepalive(&lines, 3);
    assert_eq!(lines[7], "probe-host");
    let cwd = root.path().canonicalize().unwrap();
    assert!(lines[8].starts_with("remote-baton --cwd"), "{recorded}");
    assert!(lines[8].contains(cwd.to_str().unwrap()), "{recorded}");
}

#[cfg(unix)]
#[test]
fn worktrees_ssh_runs_the_remote_command_and_forwards_the_exit_code() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let args_path = root.path().join("ssh-args");
    let fake_ssh = bin.join("ssh");
    std::fs::write(
        &fake_ssh,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$BATON_SSH_ARGS\"\nexit 7\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let home = root.path().join("home");
    let ssh_config = root.path().join("ssh-config");
    std::fs::write(&ssh_config, "Host probe-host\n  HostName 127.0.0.1\n").unwrap();
    let repo = root.path().join("app");
    std::fs::create_dir(&repo).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "worktrees",
            "--ssh",
            "probe-host",
            "create",
            "Ship it",
            "--repo",
            repo.to_str().unwrap(),
            "--branch",
            "feat/ship",
            "--json",
        ])
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("BATON_HOME", &home)
        .env("BATON_SSH_ARGS", &args_path)
        .env("BATON_SSH_BATON", "remote-baton")
        .env("BATON_SSH_CONFIG", &ssh_config)
        .current_dir(root.path())
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.exists(), "the local proxy must not create a store");
    let recorded = std::fs::read_to_string(&args_path).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(lines.len(), 8, "{recorded}");
    assert_eq!(lines[0], "-F");
    assert_eq!(lines[1], ssh_config.to_str().unwrap());
    assert_keepalive(&lines, 2);
    assert_eq!(lines[6], "probe-host");
    assert!(lines[7].starts_with("remote-baton --cwd "), "{recorded}");
    assert!(lines[7].contains(" worktrees create "), "{recorded}");
    assert!(lines[7].contains("--repo"), "{recorded}");
    assert!(lines[7].contains("--branch feat/ship"), "{recorded}");
    assert!(lines[7].ends_with("--json"), "{recorded}");
}
