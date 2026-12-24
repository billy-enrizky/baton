#![cfg(unix)]

use baton::config;
use baton::store::{BatonStore, NewThread};
use baton::types::ProviderId;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    home: tempfile::TempDir,
    codex_home: tempfile::TempDir,
    cwd: tempfile::TempDir,
}

impl Fixture {
    fn new(config_json: &str, profiles: &[(&str, &str)]) -> Fixture {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.json"), config_json).unwrap();
        for (name, body) in profiles {
            std::fs::write(codex_home.path().join(format!("{name}.config.toml")), body).unwrap();
        }
        Fixture {
            home,
            codex_home,
            cwd,
        }
    }

    fn profile_digest(&self, name: &str) -> String {
        let args = config::codex_profile_args(self.codex_home.path(), name).unwrap();
        config::codex_profile_digest(&args)
    }

    fn create_thread(&self, binding: Option<(&str, Option<&str>, Option<&str>)>) -> String {
        let store = BatonStore::open(&self.home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "resume".into(),
                cwd: self.cwd.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("gpt-6.4".into()),
            })
            .unwrap();
        if let Some((native, codex_profile, digest)) = binding {
            store
                .upsert_provider_session_with_binding(
                    &thread.id,
                    ProviderId::Codex,
                    native,
                    Some("gpt-6.4".into()),
                    None,
                    None,
                    codex_profile,
                    digest,
                )
                .unwrap();
        }
        thread.id
    }

    fn command(&self, thread: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_baton"));
        command
            .env("BATON_HOME", self.home.path())
            .env("CODEX_HOME", self.codex_home.path())
            .current_dir(self.cwd.path())
            .arg("--thread")
            .arg(thread)
            .args(args);
        command
    }
}

fn fake_codex(home: &Path, body: &str) -> PathBuf {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let codex = bin.join("codex");
    std::fs::write(&codex, body).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn resume_print_prints_profile_flags_without_running_api_key_command() {
    let home = tempfile::tempdir().unwrap();
    let codex_home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let marker = home.path().join("api-key-command-ran");
    std::fs::write(
        home.path().join("config.json"),
        format!(
            r#"{{"codex":{{"mode":"api","apiKeyEnv":"BATON_TEST_ABSENT_RESUME_KEY","codexProfile":"litellm-ergo","apiKeyCommand":["sh","-c","touch {}"]}}}}"#,
            marker.display()
        ),
    )
    .unwrap();
    std::fs::write(
        codex_home.path().join("litellm-ergo.config.toml"),
        "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
    )
    .unwrap();
    let fixture = Fixture {
        home,
        codex_home,
        cwd,
    };
    let digest = fixture.profile_digest("litellm-ergo");
    let thread = fixture.create_thread(Some((
        "native-session",
        Some("litellm-ergo"),
        Some(&digest),
    )));

    let output = fixture
        .command(&thread, &["resume", "--print"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("resume"), "{stdout}");
    assert!(stdout.contains("model=\"gpt-6.4\""), "{stdout}");
    assert!(stdout.contains("model_provider=\"litellm\""), "{stdout}");
    assert!(stdout.contains("tui.resume_cwd=current"), "{stdout}");
    assert!(stdout.contains("native-session"), "{stdout}");
    assert!(
        !marker.exists(),
        "--print must not run apiKeyCommand: {}",
        marker.display()
    );
}

#[test]
fn resume_launches_fake_codex_with_profile_flags_and_markers() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"litellm-ergo"}}"#,
        &[(
            "litellm-ergo",
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        )],
    );
    let digest = fixture.profile_digest("litellm-ergo");
    let thread = fixture.create_thread(Some((
        "native-session",
        Some("litellm-ergo"),
        Some(&digest),
    )));
    let args_file = fixture.home.path().join("codex-args.txt");
    let env_file = fixture.home.path().join("codex-env.txt");
    let bin = fake_codex(
        fixture.home.path(),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nenv > '{}'\nexit 0\n",
            args_file.display(),
            env_file.display()
        ),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = fixture
        .command(&thread, &["resume"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let args = std::fs::read_to_string(&args_file).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(
        lines,
        vec![
            "resume",
            "-c",
            "model=\"gpt-6.4\"",
            "-c",
            "model_provider=\"litellm\"",
            "-c",
            "tui.resume_cwd=current",
            "native-session",
        ]
    );
    let env = std::fs::read_to_string(&env_file).unwrap();
    assert!(
        env.contains("BATON_INTERNAL_CODEX_PROFILE=litellm-ergo"),
        "{env}"
    );
    assert!(
        env.contains(&format!("BATON_INTERNAL_CODEX_PROFILE_DIGEST={digest}")),
        "{env}"
    );
}

#[test]
fn resume_with_an_invalid_profile_exits_non_zero_before_spawning() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"broken"}}"#,
        &[("broken", "model = [\n")],
    );
    let thread = fixture.create_thread(Some(("native-session", Some("broken"), Some("invalid"))));
    let marker = fixture.home.path().join("codex-ran");
    let bin = fake_codex(
        fixture.home.path(),
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let printed = fixture
        .command(&thread, &["resume", "--print"])
        .env("PATH", path.clone())
        .output()
        .unwrap();
    assert!(!printed.status.success(), "an invalid profile must fail");
    assert!(printed.stdout.is_empty(), "{printed:?}");
    let stderr = String::from_utf8_lossy(&printed.stderr);
    assert!(stderr.contains("not valid TOML"), "{stderr}");
    assert!(!marker.exists(), "no child may start");

    let launched = fixture
        .command(&thread, &["resume"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(!launched.status.success(), "an invalid profile must fail");
    assert!(String::from_utf8_lossy(&launched.stderr).contains("not valid TOML"));
    assert!(!marker.exists(), "no child may start");
}

#[test]
fn resume_refuses_a_session_with_a_different_codex_profile_binding() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"litellm-ergo"}}"#,
        &[("litellm-ergo", "model = \"gpt-6.4\"\n")],
    );
    let thread = fixture.create_thread(Some(("native-session", Some("other"), Some("invalid"))));
    let printed = fixture
        .command(&thread, &["resume", "--print"])
        .output()
        .unwrap();
    assert!(!printed.status.success(), "a mismatched session must fail");
    assert!(printed.stdout.is_empty(), "{printed:?}");
    let stderr = String::from_utf8_lossy(&printed.stderr);
    assert!(
        stderr.contains("opened with codex profile other"),
        "{stderr}"
    );
    assert!(
        stderr.contains("active codex profile is litellm-ergo"),
        "{stderr}"
    );

    let marker = fixture.home.path().join("codex-ran");
    let bin = fake_codex(
        fixture.home.path(),
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let launched = fixture
        .command(&thread, &["resume"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        !launched.status.success(),
        "a mismatched session must fail before launching the harness"
    );
    assert!(
        String::from_utf8_lossy(&launched.stderr).contains("opened with codex profile other"),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    assert!(
        !marker.exists(),
        "no child may start for a mismatched binding"
    );
}

#[test]
fn resume_refuses_a_detached_session_profile() {
    let fixture = Fixture::new(
        r#"{"activeProfiles":{"codex":"personal"},"profiles":{"codex":{"personal":{"mode":"subscription","codexProfile":"litellm-ergo"}}}}"#,
        &[("litellm-ergo", "model = \"gpt-6.4\"\n")],
    );
    let thread = fixture.create_thread(None);
    let store = BatonStore::open(&fixture.home.path().join("baton.sqlite")).unwrap();
    store
        .upsert_provider_session_with_binding(
            &thread,
            ProviderId::Codex,
            "native-session",
            Some("gpt-6.4".to_string()),
            None,
            Some(""),
            Some(""),
            None,
        )
        .unwrap();

    let printed = fixture
        .command(&thread, &["resume", "--print"])
        .output()
        .unwrap();
    assert!(!printed.status.success(), "a detached session must fail");
    let stderr = String::from_utf8_lossy(&printed.stderr);
    assert!(
        stderr.contains(
            "opened with a profile that has been deleted, but the active profile is personal"
        ),
        "{stderr}"
    );

    let marker = fixture.home.path().join("codex-ran");
    let bin = fake_codex(
        fixture.home.path(),
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let launched = fixture
        .command(&thread, &["resume"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(!launched.status.success());
    assert!(
        !marker.exists(),
        "no child may start for a detached session"
    );
}

#[test]
fn codex_home_flag_selects_the_profile_home_for_resume() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"litellm-ergo"}}"#,
        &[(
            "litellm-ergo",
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        )],
    );
    let digest = fixture.profile_digest("litellm-ergo");
    let thread = fixture.create_thread(Some((
        "native-session",
        Some("litellm-ergo"),
        Some(&digest),
    )));
    let codex_home = fixture.codex_home.path().to_string_lossy().to_string();
    let output = fixture
        .command(&thread, &["--codex-home", &codex_home, "resume", "--print"])
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("model=\"gpt-6.4\""), "{stdout}");
    assert!(stdout.contains("model_provider=\"litellm\""), "{stdout}");
}

#[test]
fn relative_codex_home_flag_is_exported_absolute_for_resume() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"litellm-ergo"}}"#,
        &[],
    );
    let relative_home = fixture.cwd.path().join("relative-codex");
    std::fs::create_dir_all(&relative_home).unwrap();
    std::fs::write(
        relative_home.join("litellm-ergo.config.toml"),
        "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
    )
    .unwrap();
    let args = config::codex_profile_args(&relative_home, "litellm-ergo").unwrap();
    let digest = config::codex_profile_digest(&args);
    let thread_cwd = fixture.cwd.path().join("thread-work");
    std::fs::create_dir_all(&thread_cwd).unwrap();
    let store = BatonStore::open(&fixture.home.path().join("baton.sqlite")).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "relative codex home".into(),
            cwd: thread_cwd.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("gpt-6.4".into()),
        })
        .unwrap();
    store
        .upsert_provider_session_with_binding(
            &thread.id,
            ProviderId::Codex,
            "native-session",
            Some("gpt-6.4".into()),
            None,
            None,
            Some("litellm-ergo"),
            Some(&digest),
        )
        .unwrap();
    drop(store);
    let env_file = fixture.home.path().join("codex-env.txt");
    let bin = fake_codex(
        fixture.home.path(),
        &format!("#!/bin/sh\nenv > '{}'\nexit 0\n", env_file.display()),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = fixture
        .command(&thread.id, &["--codex-home", "relative-codex", "resume"])
        .env_remove("CODEX_HOME")
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let env = std::fs::read_to_string(&env_file).unwrap();
    let expected = format!(
        "CODEX_HOME={}",
        std::fs::canonicalize(&relative_home).unwrap().display()
    );
    let actual = env.lines().find(|line| line.starts_with("CODEX_HOME="));
    assert_eq!(
        actual,
        Some(expected.as_str()),
        "CODEX_HOME must stay absolute after the child changes to the thread cwd"
    );
}

#[test]
fn exec_refuses_a_mid_launch_codex_profile_change_before_spawning() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"litellm-ergo"}}"#,
        &[(
            "litellm-ergo",
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        )],
    );
    let marker = fixture.home.path().join("codex-ran");
    let bin = fake_codex(
        fixture.home.path(),
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .env("BATON_HOME", fixture.home.path())
        .env("CODEX_HOME", fixture.codex_home.path())
        .env("PATH", path)
        .env("BATON_COORDINATOR_CODEX_PROFILE_DIGEST", "0000000000000000")
        .current_dir(fixture.cwd.path())
        .args(["exec", "-p", "codex", "hello"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "a changed profile must fail the turn before spawning"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("the Codex profile changed before the coordinator started"),
        "{stderr}"
    );
    assert!(
        !marker.exists(),
        "no codex child may start when the launch snapshot changed"
    );
}

#[test]
fn exec_scrubs_the_coordinator_digest_guard_before_spawning_codex() {
    let fixture = Fixture::new(
        r#"{"codex":{"mode":"subscription","codexProfile":"litellm-ergo"}}"#,
        &[(
            "litellm-ergo",
            "model_provider = \"litellm\"\nmodel = \"gpt-6.4\"\n",
        )],
    );
    let digest = fixture.profile_digest("litellm-ergo");
    let log = fixture.home.path().join("guard-env.log");
    let body = format!(
        concat!(
            "#!/bin/sh\n",
            "printf 'guard=%s\\n' \"${{BATON_COORDINATOR_CODEX_PROFILE_DIGEST:-missing}}\" > '{log}'\n",
            "while IFS= read -r line; do\n",
            "  id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9][0-9]*\\).*/\\1/p')\n",
            "  if [ -n \"$id\" ]; then\n",
            "    printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"error\":{{\"message\":\"stop\"}}}}\\n' \"$id\"\n",
            "  fi\n",
            "done\n",
        ),
        log = log.display()
    );
    let bin = fake_codex(fixture.home.path(), &body);
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .env("BATON_HOME", fixture.home.path())
        .env("CODEX_HOME", fixture.codex_home.path())
        .env("PATH", path)
        .env("BATON_COORDINATOR_CODEX_PROFILE_DIGEST", &digest)
        .current_dir(fixture.cwd.path())
        .args(["exec", "-p", "codex", "hello"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "the fake app-server answers initialize with an error"
    );
    let logged = std::fs::read_to_string(&log).expect("the fake codex ran");
    assert!(
        logged.contains("guard=missing"),
        "the guard must not reach the provider child: {logged}"
    );
}
