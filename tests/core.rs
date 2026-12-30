use baton::handoff::{build_handoff, handoff_prompt, wrap_prompt_with_handoff, HandoffMessage};
use baton::scanner::{parse_claude_transcript, parse_codex_transcript};
use baton::store::{
    BatonStore, ImportedMessage, NativeForkCutoff, NewOrchestrationRun, NewOrchestrationTask,
    NewReviewNote, NewThread, PinMoveOutcome,
};
use baton::types::{PermissionMode, ProviderId, SessionMode, TurnPhase, TurnUsage};
use baton::usage::{cache_hit_rate, format_token_count, format_usage_line, sum_usage};
use std::io::{BufRead, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;

fn message(role: &str, text: &str) -> HandoffMessage {
    HandoffMessage {
        role: role.to_string(),
        provider: if role == "assistant" {
            Some("claude".to_string())
        } else {
            None
        },
        model: if role == "assistant" {
            Some("m".to_string())
        } else {
            None
        },
        text: text.to_string(),
    }
}

#[test]
fn draft_thread_persists_its_session_mode() {
    let store = BatonStore::memory().unwrap();
    let mut thread = store.draft_thread(NewThread {
        title: "orchestrate".to_string(),
        cwd: "/tmp/project".to_string(),
        provider_key: None,
        current_provider: ProviderId::Codex,
        current_model: None,
    });
    thread.session_mode = SessionMode::Orchestrate;
    baton::runtime::ensure_persisted(&store, &mut thread).unwrap();
    assert_eq!(
        store.get_thread(&thread.id).unwrap().unwrap().session_mode,
        SessionMode::Orchestrate
    );
}

#[test]
fn default_session_mode_is_orchestrate_and_config_can_opt_out() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        baton::config::get_default_session_mode(home.path()),
        SessionMode::Orchestrate
    );
    std::fs::write(
        home.path().join("config.json"),
        r#"{"defaultMode":"single"}"#,
    )
    .unwrap();
    assert_eq!(
        baton::config::get_default_session_mode(home.path()),
        SessionMode::Single
    );
}

#[test]
fn default_provider_refuses_a_malformed_config_without_rewriting_it() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.json");
    std::fs::write(&config, "{not json").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["default", "codex"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot parse"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "{not json");
}

#[cfg(unix)]
#[test]
fn exec_followup_runs_the_auto_review() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let repo = root.path().join("repo");
    let worktree = root.path().join("worker");
    let fake_bin = root.path().join("bin");
    for directory in [&home, &repo, &fake_bin] {
        std::fs::create_dir_all(directory).unwrap();
    }
    let git = |cwd: &Path, args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "test@test"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("README.md"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "baton/test/worker",
            &worktree.to_string_lossy(),
            "HEAD",
        ],
    );

    let fake = fake_bin.join("codex");
    std::fs::write(
        &fake,
        r#"#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


native_id = f"fake-native-{os.getpid()}"
turns = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        native_id = frame.get("params", {}).get("threadId", native_id)
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        params = frame.get("params", {})
        native_id = params.get("threadId", native_id)
        cwd = params.get("cwd")
        if cwd:
            os.chdir(cwd)
        turns += 1
        reviewer = os.environ.get("BATON_ROLE") == "reviewer"
        text = "APPROVE" if reviewer else "WORKER_DONE"
        if not reviewer:
            Path("worker.txt").write_text(f"turn {turns} at {os.getpid()}\n")
        turn_id = f"fake-turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": native_id, "turnId": turn_id, "itemId": f"m-{turns}", "delta": text}})
        send({"jsonrpc": "2.0", "method": "item/completed", "params": {"threadId": native_id, "turnId": turn_id, "item": {"type": "agentMessage", "id": f"m-{turns}", "text": text}}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": native_id, "turn": {"id": turn_id, "status": "completed", "items": [{"type": "agentMessage", "id": f"m-{turns}", "text": text}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.join("roles.json"),
        r#"{"schema_version":1,"review":true,"roles":{"orchestrator":{"provider":"codex","model":"fake-model"},"planner":{"provider":"codex","model":"fake-model"},"implementor":{"provider":"codex","model":"fake-model"},"reviewer":{"provider":"codex","model":"fake-model"}}}"#,
    )
    .unwrap();

    let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
    store
        .create_thread_with_id(
            NewThread {
                title: "worker".to_string(),
                cwd: worktree.to_string_lossy().to_string(),
                provider_key: Some(ProviderId::Codex.into()),
                current_provider: ProviderId::Codex,
                current_model: Some("fake-model".to_string()),
            },
            "worker-thread".to_string(),
        )
        .unwrap();
    let worktree_text = worktree.to_string_lossy().to_string();
    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-12345678",
            "goal",
            ProviderId::Codex,
            "fake-model",
            None,
            r#"{"tasks":[]}"#,
            false,
        ))
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-1",
            run_id: "run-12345678",
            position: 1,
            title: "worker",
            provider: &ProviderId::Codex.into(),
            model: "fake-model",
            prompt: "prompt",
            worktree_path: Some(&worktree_text),
            branch: Some("baton/test/worker"),
            commit_sha: Some("old-commit"),
            thread_id: Some("worker-thread"),
            status: "completed",
            text: Some("old answer"),
            error: None,
            created_at: "2026-12-10T00:00:00Z",
            finished_at: Some("2026-12-10T00:00:01Z"),
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .set_orchestration_task_review(
            "run-12345678",
            "task-1",
            "approve",
            Some("APPROVE"),
            "2026-12-10T00:00:02Z",
        )
        .unwrap();
    store
        .finish_orchestration_run("run-12345678", "completed")
        .unwrap();
    drop(store);

    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "exec",
            "-t",
            "worker-thread",
            "-p",
            "codex",
            "--json",
            "say ok again",
        ])
        .current_dir(&repo)
        .env("BATON_HOME", &home)
        .env(
            "PATH",
            format!(
                "{}:{}",
                fake_bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(value["worker_followup"]["status"], "completed", "{value}");
    assert_eq!(value["review"]["status"], "approve", "{value}");

    let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
    let task = store
        .list_orchestration_tasks("run-12345678")
        .unwrap()
        .remove(0);
    assert_eq!(task.review_status.as_deref(), Some("approve"));
    assert_ne!(task.commit_sha.as_deref(), Some("old-commit"));
    drop(store);

    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "exec",
            "-t",
            "worker-thread",
            "-p",
            "codex",
            "--json",
            "--no-review",
            "say ok once more",
        ])
        .current_dir(&repo)
        .env("BATON_HOME", &home)
        .env(
            "PATH",
            format!(
                "{}:{}",
                fake_bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(value["worker_followup"]["status"], "completed", "{value}");
    assert!(value["review"].is_null(), "{value}");

    let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
    let task = store
        .list_orchestration_tasks("run-12345678")
        .unwrap()
        .remove(0);
    assert_eq!(task.review_status.as_deref(), Some("pending"));
}

#[test]
fn cli_reference_lists_exactly_the_registered_subcommands() {
    use clap::CommandFactory;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs-site/reference/cli.mdx");
    let doc = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let mut documented = std::collections::BTreeSet::new();
    for line in doc.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("baton") {
            continue;
        }
        let Some(word) = words.next() else { continue };
        let plain = word.starts_with(|ch: char| ch.is_ascii_lowercase())
            && word.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-');
        if plain {
            documented.insert(word.to_string());
        }
    }
    let registered: std::collections::BTreeSet<String> = baton::cli::Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_string())
        .filter(|name| name != "help")
        .collect();
    assert_eq!(
        registered, documented,
        "docs-site/reference/cli.mdx must list every CLI subcommand and nothing else"
    );
}

#[test]
fn resume_names_a_configured_agent_instead_of_a_missing_harness() {
    let home = tempfile::tempdir().unwrap();
    let thread = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        store
            .create_thread(NewThread {
                title: "agent thread".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: Some(baton::types::ProviderKey::from_stored("my-agent")),
                current_provider: ProviderId::Claude,
                current_model: Some("m-1".into()),
            })
            .unwrap()
    };

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["resume", "-t", &thread.id])
        .env("BATON_HOME", home.path())
        .current_dir(home.path())
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "resume must refuse an agent thread"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("runs my-agent") && stderr.contains("baton chat -t"),
        "the refusal names the agent and the way in: {stderr}"
    );
    assert!(
        !stderr.contains("claude session"),
        "the refusal must not pretend the thread belongs to claude: {stderr}"
    );
}

#[test]
fn roles_json_reports_overrides_and_hook_declarations() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("roles.json"),
        r#"{"roles":{"orchestrator":{"provider":"codex","model":"deepseek-ai/DeepSeek-V4.1-Flash-1017"},"planner":{"provider":"codex","model":"deepseek-ai/DeepSeek-V4.1-Flash-1017"},"implementor":{"provider":"codex","model":"deepseek-ai/DeepSeek-V4.1-Flash-1017","effort":"high"},"reviewer":{"provider":"codex","model":"deepseek-ai/DeepSeek-V4.1-Flash-1017"}},"hooks":{"before_plan":[{"argv":["true"],"timeout_secs":5}]}}"#,
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["roles", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["roles"].as_array().unwrap().len(), 4);
    assert_eq!(value["roles"][0]["provider"], "codex");
    assert_eq!(
        value["roles"][0]["model"],
        "deepseek-ai/DeepSeek-V4.1-Flash-1017"
    );
    assert_eq!(value["roles"][0]["config_source"], "user");
    assert_eq!(value["roles"][0]["prompt_source"], "default");
    assert!(value["roles"][0]["prompt_path"]
        .as_str()
        .unwrap()
        .ends_with("/roles/orchestrator.md"));
    assert_eq!(value["roles"][2]["effort"], "high");
    assert_eq!(value["hooks"]["before_plan"][0]["argv"][0], "true");
    assert_eq!(value["hooks"]["before_plan"][0]["timeout_secs"], 5);
}

#[test]
fn orchestrate_plan_only_uses_the_orchestrator_role_for_greetings() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("roles.json"),
        r#"{"roles":{"orchestrator":{"provider":"codex","model":"orch-model"},"planner":{"provider":"claude","model":"plan-model"}}}"#,
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "-C",
            repo.path().to_str().unwrap(),
            "orchestrate",
            "--plan-only",
            "--json",
            "hi",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["coordinator"]["provider"], "codex");
    assert_eq!(value["coordinator"]["model"], "orch-model");
    assert_eq!(value["tasks"][0]["provider"], "codex");
    assert_eq!(value["tasks"][0]["model"], "orch-model");
    assert_eq!(value["tasks"][0]["prompt"], "hi");

    let rejected = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "-C",
            repo.path().to_str().unwrap(),
            "--provider",
            "codex",
            "orchestrate",
            "--plan-only",
            "--json",
            "hi",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("uses role settings"));

    let plan_path = repo.path().join("plan.json");
    std::fs::write(
        &plan_path,
        r#"{"tasks":[{"title":"one","provider":"codex","prompt":"do it"}]}"#,
    )
    .unwrap();
    let non_git = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "-C",
            repo.path().to_str().unwrap(),
            "orchestrate",
            "--plan-file",
            plan_path.to_str().unwrap(),
            "do it",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!non_git.status.success());
    assert!(String::from_utf8_lossy(&non_git.stderr).contains("requires a git repository"));
}

#[cfg(unix)]
#[test]
fn orchestration_uses_a_newer_baton_from_path() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@test"]);
    git(&["config", "user.name", "test"]);
    std::fs::write(repo.path().join("README.md"), "path worker\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);

    std::fs::write(home.path().join("roles.json"), r#"{"review":false}"#).unwrap();
    let plan = home.path().join("plan.json");
    std::fs::write(
        &plan,
        r#"{"tasks":[{"title":"path worker","provider":"codex","prompt":"do it"}]}"#,
    )
    .unwrap();
    let fake = bin.path().join("baton");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf '%s\\n' '{\"type\":\"result\",\"thread_id\":\"path-worker\",\"ok\":true,\"phase\":\"completed\",\"text\":\"NEWER_BATON_FROM_PATH\"}'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&fake, permissions).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&fake)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
        .unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "-C",
            repo.path().to_str().unwrap(),
            "orchestrate",
            "--plan-file",
            plan.to_str().unwrap(),
            "--json",
            "run the path worker",
        ])
        .env("BATON_HOME", home.path())
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("NEWER_BATON_FROM_PATH"), "{text}");
}

#[test]
fn shipped_worktree_branches_are_only_the_ones_with_pr_urls() {
    let store = BatonStore::memory().unwrap();
    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-1",
            "goal",
            ProviderId::Codex,
            "model",
            None,
            "{}",
            false,
        ))
        .unwrap();
    for (id, branch, pr) in [
        (
            "task-1",
            "baton/run-1/one",
            Some("https://example.test/pr/1"),
        ),
        ("task-2", "baton/run-1/two", None),
    ] {
        store
            .add_orchestration_task(&NewOrchestrationTask {
                id,
                run_id: "run-1",
                position: 1,
                title: id,
                provider: &ProviderId::Codex.into(),
                model: "model",
                prompt: "prompt",
                worktree_path: Some("/tmp/worktree"),
                branch: Some(branch),
                commit_sha: Some("commit"),
                thread_id: None,
                status: "completed",
                text: None,
                error: None,
                created_at: "now",
                finished_at: Some("now"),
                snapshot_base: None,
                snapshot_tree: None,
                reasoning_effort: None,
            })
            .unwrap();
        if let Some(pr) = pr {
            store.mark_orchestration_task_pr(id, pr).unwrap();
        }
    }
    assert_eq!(
        store.shipped_worktree_branches().unwrap(),
        vec!["baton/run-1/one".to_string()]
    );
}

#[test]
fn worker_followup_updates_task_and_clears_merge_and_pr_markers() {
    let store = BatonStore::memory().unwrap();
    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-followup",
            "goal",
            ProviderId::Codex,
            "model",
            None,
            "{}",
            false,
        ))
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-followup",
            run_id: "run-followup",
            position: 1,
            title: "worker task",
            provider: &ProviderId::Codex.into(),
            model: "model",
            prompt: "prompt",
            worktree_path: Some("/tmp/worktree"),
            branch: Some("baton/run-followup/worker-task"),
            commit_sha: Some("old-commit"),
            thread_id: Some("thread-worker"),
            status: "completed",
            text: Some("old text"),
            error: None,
            created_at: "now",
            finished_at: Some("now"),
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .mark_orchestration_task_merged("task-followup", "merged")
        .unwrap();
    store
        .mark_orchestration_task_pr("task-followup", "https://example.test/pr/1")
        .unwrap();
    store
        .finish_orchestration_run("run-followup", "completed")
        .unwrap();

    let task = store
        .orchestration_task_for_thread("thread-worker")
        .unwrap()
        .unwrap();
    store
        .update_orchestration_task_success(
            &task.id,
            Some("follow-up text"),
            Some("new-commit"),
            true,
        )
        .unwrap();
    store
        .refresh_orchestration_run_status("run-followup")
        .unwrap();

    let task = store
        .orchestration_task_for_thread("thread-worker")
        .unwrap()
        .unwrap();
    assert_eq!(task.status, "completed");
    assert_eq!(task.text.as_deref(), Some("follow-up text"));
    assert_eq!(task.commit_sha.as_deref(), Some("new-commit"));
    assert!(task.merged_at.is_none(), "a new commit is no longer merged");
    assert!(task.pr_url.is_none(), "a new commit must be pushed again");
    assert_eq!(
        task.review_status.as_deref(),
        Some("pending"),
        "a new commit must be reviewed again"
    );
    assert_eq!(
        store.list_orchestration_runs(10).unwrap()[0].status,
        "needs_review"
    );

    store
        .mark_orchestration_task_merged("task-followup", "merged")
        .unwrap();
    store
        .mark_orchestration_task_pr("task-followup", "https://example.test/pr/2")
        .unwrap();
    store
        .update_orchestration_task_success(&task.id, Some("no file changes"), None, false)
        .unwrap();
    let task = store
        .orchestration_task_for_thread("thread-worker")
        .unwrap()
        .unwrap();
    assert_eq!(
        task.commit_sha.as_deref(),
        Some("new-commit"),
        "a no-change follow-up keeps the existing commit"
    );
    assert!(task.merged_at.is_some());
    assert!(task.pr_url.is_some());
}

#[test]
fn worker_failure_without_a_commit_updates_task_and_run_status() {
    let store = BatonStore::memory().unwrap();
    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-failure",
            "goal",
            ProviderId::Codex,
            "model",
            None,
            "{}",
            false,
        ))
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-failure",
            run_id: "run-failure",
            position: 1,
            title: "worker task",
            provider: &ProviderId::Codex.into(),
            model: "model",
            prompt: "prompt",
            worktree_path: Some("/tmp/worktree"),
            branch: Some("baton/run-failure/worker-task"),
            commit_sha: None,
            thread_id: Some("thread-failure"),
            status: "completed",
            text: None,
            error: None,
            created_at: "now",
            finished_at: Some("now"),
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .finish_orchestration_run("run-failure", "completed")
        .unwrap();

    store
        .update_orchestration_task_failure("task-failure", "failed", Some("last attempt"), "boom")
        .unwrap();
    store
        .refresh_orchestration_run_status("run-failure")
        .unwrap();
    let task = store
        .orchestration_task_for_thread("thread-failure")
        .unwrap()
        .unwrap();
    assert_eq!(task.status, "failed");
    assert_eq!(task.error.as_deref(), Some("boom"));
    assert_eq!(task.text.as_deref(), Some("last attempt"));
    assert!(task.commit_sha.is_none());
    assert_eq!(
        store.list_orchestration_runs(10).unwrap()[0].status,
        "failed"
    );

    store
        .update_orchestration_task_failure("task-failure", "cancelled", None, "interrupted")
        .unwrap();
    store
        .refresh_orchestration_run_status("run-failure")
        .unwrap();
    assert_eq!(
        store.list_orchestration_runs(10).unwrap()[0].status,
        "cancelled"
    );
}

#[test]
fn pending_native_rewind_blocks_other_turns_and_clears_on_retry() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "rewind".to_string(),
            cwd: "/tmp/project".to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&thread.id, 1, "user", None, None, "one")
        .unwrap();
    store
        .add_message(&thread.id, 2, "user", None, None, "two")
        .unwrap();
    store
        .set_native_rewind_pending(&thread.id, ProviderId::Codex, 2)
        .unwrap();
    let error = store.rewind_thread(&thread.id, 3).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("pending codex native rewind to turn 2"),
        "{error}"
    );
    assert_eq!(
        store
            .native_rewind_pending(&thread.id)
            .unwrap()
            .map(|pending| pending.turn),
        Some(2)
    );

    store
        .rewind_thread_keeping_provider_sessions(&thread.id, 2)
        .unwrap();
    assert!(store.native_rewind_pending(&thread.id).unwrap().is_none());
    let messages = store.list_messages(&thread.id).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "one");
}

#[test]
fn store_crud_and_thread_lifecycle() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "New thread".to_string(),
            cwd: "/tmp/project".to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    assert_eq!(
        store.get_thread(&thread.id).unwrap().unwrap().title,
        "New thread"
    );
    assert_eq!(store.list_threads(Some("/tmp/project")).unwrap().len(), 1);
    assert_eq!(store.list_threads(Some("/tmp/other")).unwrap().len(), 0);

    assert_eq!(thread.session_mode, SessionMode::Single);
    store
        .set_thread_session_mode(&thread.id, SessionMode::Orchestrate)
        .unwrap();
    assert_eq!(
        store.get_thread(&thread.id).unwrap().unwrap().session_mode,
        SessionMode::Orchestrate
    );

    store
        .set_thread_provider(
            &thread.id,
            ProviderId::Codex,
            Some("gpt-6.1-sol".to_string()),
        )
        .unwrap();
    let updated = store.get_thread(&thread.id).unwrap().unwrap();
    assert_eq!(updated.current_provider, ProviderId::Codex);
    assert_eq!(updated.current_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(store.next_turn_number(&thread.id).unwrap(), 1);

    store
        .add_message(
            &thread.id,
            1,
            "user",
            Some("codex"),
            Some("gpt-6.1-sol"),
            "hello",
        )
        .unwrap();
    store
        .add_message(
            &thread.id,
            1,
            "assistant",
            Some("codex"),
            Some("gpt-6.1-sol"),
            "hi",
        )
        .unwrap();
    assert_eq!(store.next_turn_number(&thread.id).unwrap(), 2);
    assert_eq!(store.list_messages(&thread.id).unwrap().len(), 2);
}

#[test]
fn thread_pins_persist_and_sort_before_recent_threads() {
    let store = BatonStore::memory().unwrap();
    let older = store
        .create_thread(NewThread {
            title: "older".to_string(),
            cwd: "/tmp/pins".to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    let newer = store
        .create_thread(NewThread {
            title: "newer".to_string(),
            cwd: "/tmp/pins".to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();

    store.set_thread_pinned(&older.id, true).unwrap();
    let display = store
        .list_threads_for_path_display(std::path::Path::new("/tmp/pins"))
        .unwrap();
    assert_eq!(display[0].id, older.id);
    assert!(display[0].pinned);
    assert!(!display[1].pinned);
    let semantic = store.list_threads(Some("/tmp/pins")).unwrap();
    assert_eq!(semantic[0].id, newer.id, "default resolution stays newest");

    store.set_thread_pinned(&older.id, false).unwrap();
    let display = store
        .list_threads_for_path_display(std::path::Path::new("/tmp/pins"))
        .unwrap();
    assert_eq!(display[0].id, newer.id);
    assert!(!store.get_thread(&older.id).unwrap().unwrap().pinned);
}

#[test]
fn pin_order_keys_sort_and_can_be_swapped() {
    let store = BatonStore::memory().unwrap();
    let mut ids = Vec::new();
    for title in ["first", "second", "third"] {
        ids.push(
            store
                .create_thread(NewThread {
                    title: title.to_string(),
                    cwd: "/tmp/pin-order".to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Claude,
                    current_model: None,
                })
                .unwrap()
                .id,
        );
    }
    for id in &ids {
        store.set_thread_pinned(id, true).unwrap();
    }
    let display = store
        .list_threads_for_path_display(std::path::Path::new("/tmp/pin-order"))
        .unwrap();
    assert_eq!(
        display
            .iter()
            .map(|thread| thread.id.as_str())
            .collect::<Vec<_>>(),
        vec![ids[2].as_str(), ids[1].as_str(), ids[0].as_str()]
    );
    assert!(display.iter().all(|thread| thread.pin_order_key.is_some()));

    assert_eq!(
        store
            .move_thread_pin(&ids[1], std::path::Path::new("/tmp/pin-order"), true)
            .unwrap(),
        PinMoveOutcome::Moved
    );
    let display = store
        .list_threads_for_path_display(std::path::Path::new("/tmp/pin-order"))
        .unwrap();
    assert_eq!(
        display
            .iter()
            .map(|thread| thread.id.as_str())
            .collect::<Vec<_>>(),
        vec![ids[1].as_str(), ids[2].as_str(), ids[0].as_str()]
    );

    store.set_thread_pinned(&ids[1], false).unwrap();
    assert!(store
        .get_thread(&ids[1])
        .unwrap()
        .unwrap()
        .pin_order_key
        .is_none());
}

#[test]
fn pin_order_key_backfills_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("baton.sqlite");
    let (first_id, second_id, third_id);
    {
        let store = BatonStore::open(&path).unwrap();
        let first = store
            .create_thread(NewThread {
                title: "first".to_string(),
                cwd: "/tmp/pin-backfill".to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let second = store
            .create_thread(NewThread {
                title: "second".to_string(),
                cwd: "/tmp/pin-backfill".to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let third = store
            .create_thread(NewThread {
                title: "third".to_string(),
                cwd: "/tmp/pin-backfill".to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store.set_thread_pinned(&first.id, true).unwrap();
        store.set_thread_pinned(&second.id, true).unwrap();
        store.set_thread_pinned(&third.id, true).unwrap();
        first_id = first.id;
        second_id = second.id;
        third_id = third.id;
    }
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute(
            "UPDATE threads SET pin_order_key = NULL, updated_at = '2026-01-02T03:04:05.006000999Z' WHERE id = ?",
            rusqlite::params![first_id],
        )
        .unwrap();
        raw.execute(
            "UPDATE threads SET pin_order_key = NULL, updated_at = 'not-a-date' WHERE id = ?",
            rusqlite::params![second_id],
        )
        .unwrap();
        raw.execute(
            "UPDATE threads SET pin_order_key = '2026-01-02T03:04:05.006000Z', updated_at = '2000-01-02T03:04:05.006Z' WHERE id = ?",
            rusqlite::params![third_id],
        )
        .unwrap();
    }
    let store = BatonStore::open(&path).unwrap();
    assert_eq!(
        store
            .get_thread(&first_id)
            .unwrap()
            .unwrap()
            .pin_order_key
            .as_deref(),
        Some("2026-01-02T03:04:05.006001Z")
    );
    assert_eq!(
        store
            .get_thread(&second_id)
            .unwrap()
            .unwrap()
            .pin_order_key
            .as_deref(),
        Some("2026-01-02T03:04:05.006002Z")
    );
    assert_eq!(
        store
            .get_thread(&third_id)
            .unwrap()
            .unwrap()
            .pin_order_key
            .as_deref(),
        Some("2026-01-02T03:04:05.006000Z")
    );
    assert_eq!(
        store
            .list_threads_for_path_display(std::path::Path::new("/tmp/pin-backfill"))
            .unwrap()
            .into_iter()
            .map(|thread| thread.id)
            .collect::<Vec<_>>(),
        vec![second_id, first_id.clone(), third_id]
    );
    let created_at = store.get_thread(&first_id).unwrap().unwrap().created_at;
    drop(store);
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute(
        "UPDATE threads SET pin_order_key = NULL, updated_at = 'not-a-date'",
        [],
    )
    .unwrap();
    drop(raw);
    let store = BatonStore::open(&path).unwrap();
    let expected = chrono::DateTime::parse_from_rfc3339(&created_at)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    assert_eq!(
        store
            .get_thread(&first_id)
            .unwrap()
            .unwrap()
            .pin_order_key
            .as_deref(),
        Some(expected.as_str())
    );
    let mut keys = store
        .list_threads_for_path_display(std::path::Path::new("/tmp/pin-backfill"))
        .unwrap()
        .into_iter()
        .filter_map(|thread| thread.pin_order_key)
        .collect::<Vec<_>>();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), 3);
}

#[test]
fn project_add_registers_a_directory_and_projects_json_lists_it() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let canonical = project.path().canonicalize().unwrap();
    let name = canonical.file_name().unwrap().to_string_lossy().to_string();

    let added = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "add", project.path().to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&added.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["added"], true);
    assert_eq!(value["path"], canonical.to_string_lossy().to_string());
    assert_eq!(value["name"], name);

    let again = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "add", project.path().to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(again.status.success());
    let value: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(value["added"], false);

    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(listed.status.success());
    let value: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1, "{projects:?}");
    assert_eq!(projects[0]["path"], canonical.to_string_lossy().to_string());
    assert_eq!(projects[0]["threads"], 0);
    assert_eq!(projects[0]["latest_thread"], serde_json::Value::Null);
    assert_eq!(projects[0]["latest_title"], serde_json::Value::Null);

    let missing = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "add",
            home.path().join("missing").to_str().unwrap(),
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("cannot resolve project path"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

#[test]
fn project_clone_clones_a_local_repository_and_registers_it() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source-repo");
    std::fs::create_dir_all(&source).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@test"]);
    git(&["config", "user.name", "test"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(source.join("README.md"), "clone\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-qm", "init"]);

    let destination = root.path().join("cloned");
    let cloned = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "clone",
            source.to_str().unwrap(),
            "--path",
            destination.to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        cloned.status.success(),
        "{}",
        String::from_utf8_lossy(&cloned.stderr)
    );
    let canonical = destination.canonicalize().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&cloned.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["added"], true);
    assert_eq!(value["path"], canonical.to_string_lossy().to_string());
    assert_eq!(value["name"], "cloned");
    assert_eq!(
        std::fs::read_to_string(canonical.join("README.md")).unwrap(),
        "clone\n"
    );

    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(listed.status.success());
    let value: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert!(value["projects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|project| project["path"] == canonical.to_string_lossy().to_string()));

    let again = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "clone",
            source.to_str().unwrap(),
            "--path",
            destination.to_str().unwrap(),
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!again.status.success());
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("destination already exists"),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
}

#[test]
fn project_clone_derives_the_repository_name_from_the_url() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source").join("derived-repo");
    std::fs::create_dir_all(&source).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@test"]);
    git(&["config", "user.name", "test"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(source.join("README.md"), "derived\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-qm", "init"]);

    let out = root.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let cloned = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "clone", source.to_str().unwrap(), "--json"])
        .current_dir(&out)
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        cloned.status.success(),
        "{}",
        String::from_utf8_lossy(&cloned.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&cloned.stdout).unwrap();
    assert_eq!(value["name"], "derived-repo");
    assert_eq!(
        value["path"],
        out.join("derived-repo")
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string()
    );
}

#[test]
fn project_remove_unregisters_a_project_and_keeps_threads() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let canonical = project.path().canonicalize().unwrap();

    let added = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "add", project.path().to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(added.status.success());
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "kept thread".to_string(),
            cwd: canonical.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    drop(store);

    let removed = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "remove",
            project.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&removed.stdout).unwrap();
    assert_eq!(value["removed"], true);
    assert_eq!(value["path"], canonical.to_string_lossy().to_string());

    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(listed.status.success());
    let value: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1, "the thread keeps the project visible");
    assert_eq!(projects[0]["threads"], 1);
    assert_eq!(projects[0]["latest_thread"], thread.id);

    let again = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "remove",
            project.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(again.status.success());
    let value: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(value["removed"], false);

    let missing = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "remove",
            home.path().join("missing").to_str().unwrap(),
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        missing.status.success(),
        "removing a missing path is a no-op"
    );
}

#[test]
fn project_setup_runs_only_after_trust_and_records_an_audit_row() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let canonical = project.path().canonicalize().unwrap();
    let config = project.path().join("baton.json");
    std::fs::write(&config, r#"{"worktree":{"setup":["printf setup-ok"]}}"#).unwrap();

    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "trust",
            project.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        trust.status.success(),
        "{}",
        String::from_utf8_lossy(&trust.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&trust.stdout).unwrap();
    assert_eq!(value["trusted"], true);
    assert_eq!(value["path"], canonical.to_string_lossy().to_string());
    assert_eq!(value["setup"][0], "printf setup-ok");
    let digest = value["config_sha256"].as_str().unwrap().to_string();
    assert_eq!(digest.len(), 64);

    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(listed.status.success());
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed["projects"][0]["config"], "ready");
    assert_eq!(listed["projects"][0]["trusted"], true);
    assert_eq!(listed["projects"][0]["setup_commands"], 1);
    assert_eq!(listed["projects"][0]["config_sha256"], digest);

    let no_yes = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "setup",
            project.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!no_yes.status.success());
    assert!(
        String::from_utf8_lossy(&no_yes.stderr).contains("--json requires --yes"),
        "{}",
        String::from_utf8_lossy(&no_yes.stderr)
    );

    let setup = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "setup",
            project.path().to_str().unwrap(),
            "--yes",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&setup.stdout).unwrap();
    assert_eq!(value["status"], "completed");
    assert_eq!(value["commands"][0]["output"], "setup-ok");
    assert_eq!(value["commands"][0]["exit_code"], 0);

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "project.setup"
                && event.target.as_deref() == Some(canonical.to_string_lossy().as_ref())
                && event.result == "completed"
        }),
        "{audit:?}"
    );
    drop(store);

    std::fs::write(
        &config,
        r#"{"worktree":{"setup":["printf setup-ok","printf second"]}}"#,
    )
    .unwrap();
    let stale = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "setup",
            project.path().to_str().unwrap(),
            "--yes",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!stale.status.success(), "an edited config is untrusted");
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("not trusted"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );

    let untrust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "untrust",
            project.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(untrust.status.success());
    let value: serde_json::Value = serde_json::from_slice(&untrust.stdout).unwrap();
    assert_eq!(value["removed"], true);

    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert!(
        listed["projects"].as_array().unwrap().is_empty(),
        "an untrusted project with no thread or registration disappears"
    );
}

#[cfg(unix)]
#[test]
fn worktrees_clean_runs_a_trusted_teardown_before_removal() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let marker = tempfile::tempdir().unwrap();
    let marker_file = marker.path().join("teardown.txt");
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "teardown@example.com"]);
    git(&["config", "user.name", "teardown"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.path().join("README.md"), "# teardown\n").unwrap();
    let write_config = |command: &str| {
        std::fs::write(
            repo.path().join("baton.json"),
            serde_json::json!({ "worktree": {
                "setup": ["printf setup"],
                "teardown": [command],
            }})
            .to_string(),
        )
        .unwrap();
        git(&["add", "baton.json"]);
        git(&["commit", "-qm", command]);
    };
    write_config(&format!(
        "printf cleaned > {}",
        marker_file.to_string_lossy()
    ));

    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", repo.path().to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        trust.status.success(),
        "{}",
        String::from_utf8_lossy(&trust.stderr)
    );

    let repo_root = baton::worktree::repo_root(repo.path()).unwrap();
    let created =
        baton::worktree::create(home.path(), &repo_root, "run-teardown", "Teardown check").unwrap();
    let clean = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["worktrees", "--clean", "--force", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        clean.status.success(),
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(value["removed"].as_array().unwrap().len(), 1, "{value}");
    assert!(!created.path.exists());
    assert_eq!(
        std::fs::read_to_string(&marker_file).unwrap(),
        "cleaned",
        "teardown ran before the worktree was removed"
    );
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let root = repo_root.to_string_lossy().to_string();
    assert!(
        store.list_audit_events(20).unwrap().iter().any(|event| {
            event.action == "project.teardown"
                && event.result == "completed"
                && event.target.as_deref() == Some(root.as_str())
        }),
        "the teardown audit row is missing"
    );
    drop(store);

    write_config("exit 7");
    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", repo.path().to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(trust.status.success());
    let blocked = baton::worktree::create(
        home.path(),
        &repo_root,
        "run-teardown-fail",
        "Teardown failure",
    )
    .unwrap();
    let clean = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["worktrees", "--clean", "--force", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(clean.status.success());
    let value: serde_json::Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(value["removed"].as_array().unwrap().len(), 0, "{value}");
    assert!(
        value["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("teardown failed"),
        "{value}"
    );
    assert!(
        value["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("command 1 exited 7"),
        "{value}"
    );
    assert!(
        blocked.path.exists(),
        "a failed teardown keeps the worktree"
    );
}

#[test]
fn project_trust_accepts_a_teardown_only_config() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        repo.path().join("baton.json"),
        r#"{"worktree":{"teardown":["echo clean"]}}"#,
    )
    .unwrap();

    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", repo.path().to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        trust.status.success(),
        "{}",
        String::from_utf8_lossy(&trust.stderr)
    );
    let text = String::from_utf8_lossy(&trust.stdout);
    assert!(
        text.contains("teardown runs when a worktree is cleaned"),
        "{text}"
    );
    assert!(text.contains("$ echo clean"), "{text}");
    assert!(
        !text.contains("setup runs when a worktree is created"),
        "{text}"
    );

    let json = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", repo.path().to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        json.status.success(),
        "{}",
        String::from_utf8_lossy(&json.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["setup"].as_array().unwrap().len(), 0, "{value}");
    assert_eq!(value["teardown"][0], "echo clean", "{value}");
}

#[test]
fn worktrees_clean_keeps_a_worktree_when_the_trust_store_cannot_open() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "teardown@example.com"]);
    git(&["config", "user.name", "teardown"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.path().join("README.md"), "# teardown\n").unwrap();
    std::fs::write(
        repo.path().join("baton.json"),
        r#"{"worktree":{"setup":["printf setup"],"teardown":["printf clean"]}}"#,
    )
    .unwrap();
    git(&["add", "README.md", "baton.json"]);
    git(&["commit", "-qm", "init"]);

    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", repo.path().to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        trust.status.success(),
        "{}",
        String::from_utf8_lossy(&trust.stderr)
    );

    let repo_root = baton::worktree::repo_root(repo.path()).unwrap();
    let created =
        baton::worktree::create(home.path(), &repo_root, "run-store", "Store check").unwrap();
    let db = rusqlite::Connection::open(home.path().join("baton.sqlite")).unwrap();
    db.pragma_update(None, "user_version", baton::store::SCHEMA_VERSION + 1)
        .unwrap();
    drop(db);

    let clean = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["worktrees", "--clean", "--force", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        clean.status.success(),
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(value["removed"].as_array().unwrap().len(), 0, "{value}");
    assert!(
        value["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("teardown trust unavailable"),
        "{value}"
    );
    assert!(
        created.path.exists(),
        "an unreadable trust store keeps the worktree"
    );
}

#[test]
fn project_setup_reports_a_failed_command_and_audits_it() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let canonical = project.path().canonicalize().unwrap();
    std::fs::write(
        project.path().join("baton.json"),
        r#"{"worktree":{"setup":["exit 7"]}}"#,
    )
    .unwrap();

    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", project.path().to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(trust.status.success());

    let setup = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "project",
            "setup",
            project.path().to_str().unwrap(),
            "--yes",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!setup.status.success(), "a failed command fails setup");
    let value: serde_json::Value = serde_json::from_slice(&setup.stdout).unwrap();
    assert_eq!(value["status"], "failed");
    assert_eq!(value["commands"][0]["exit_code"], 7);
    assert_eq!(value["commands"][0]["exit"], "7");
    assert!(
        String::from_utf8_lossy(&setup.stderr).contains("project setup failed"),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "project.setup"
                && event.target.as_deref() == Some(canonical.to_string_lossy().as_ref())
                && event.result == "failed"
        }),
        "{audit:?}"
    );
}

#[cfg(unix)]
fn task_cli_fixture(command: &str) -> (tempfile::TempDir, std::path::PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;

    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "task@example.com"]);
    git(&["config", "user.name", "task"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.path().join("README.md"), "# task\n").unwrap();
    std::fs::write(
        repo.path().join("baton.json"),
        serde_json::json!({ "worktree": { "setup": [command] } }).to_string(),
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    let origin = repo.path().to_string_lossy().to_string();
    git(&["remote", "add", "origin", &origin]);

    let gh = repo.path().join("fake-gh-task");
    std::fs::write(
        &gh,
        r#"#!/bin/sh
set -eu
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"nameWithOwner":"example/repo"}'
  exit 0
fi
if [ "$1" = "issue" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{"number":12,"title":"Fix the parser","url":"https://github.com/example/repo/issues/12","body":"The parser drops tokens.","state":"OPEN","labels":[]}'
  exit 0
fi
exit 1
"#,
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let root = baton::worktree::project_identity_root(repo.path())
        .unwrap()
        .to_string_lossy()
        .to_string();
    (repo, gh, root)
}

#[cfg(unix)]
fn linear_mock_server(body: String) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stream.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..position]).to_string();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                    })
                    .unwrap_or(0);
                if request.len() >= position + 4 + length {
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8_lossy(&request).to_string()
    });
    (format!("http://{address}/graphql"), handle)
}

#[cfg(unix)]
fn trust_task_project(home: &Path, repo: &Path) {
    let trust = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["project", "trust", repo.to_str().unwrap(), "--json"])
        .env("BATON_HOME", home)
        .output()
        .unwrap();
    assert!(
        trust.status.success(),
        "{}",
        String::from_utf8_lossy(&trust.stderr)
    );
}

#[cfg(unix)]
fn run_task_cli(home: &Path, repo: &Path, gh: &Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["task", "12", "--json"])
        .current_dir(repo)
        .env("BATON_HOME", home)
        .env("BATON_GH_BIN", gh)
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn linear_task_cli_creates_a_worktree_and_reports_json() {
    let (repo, _gh, _root) = task_cli_fixture("printf linear > from-linear-cli.txt");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), repo.path());
    let (endpoint, server) = linear_mock_server(
        r#"{"data":{"issue":{"identifier":"ENG-123","title":"Fix parser","description":"Body text","url":"https://linear.app/x/ENG-123","state":{"name":"In Progress","type":"started"}}}}"#
            .to_string(),
    );
    std::fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "linear": {
                "endpoint": endpoint,
                "apiKeyEnv": "BATON_TEST_LINEAR_CLI_KEY"
            }
        })
        .to_string(),
    )
    .unwrap();
    std::env::set_var("BATON_TEST_LINEAR_CLI_KEY", "test-key");
    let task = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["task", "--linear", "ENG-123", "--json"])
        .current_dir(repo.path())
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    std::env::remove_var("BATON_TEST_LINEAR_CLI_KEY");
    assert!(
        task.status.success(),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&task.stdout).unwrap();
    assert_eq!(value["identifier"], "ENG-123");
    assert_eq!(value["title"], "Fix parser");
    assert!(
        value["branch"]
            .as_str()
            .unwrap()
            .ends_with("linear-eng-123"),
        "{}",
        value["branch"]
    );
    assert!(!value["repo"].as_str().unwrap().is_empty());
    assert_eq!(value["setup"]["status"], "completed");
    let worktree = Path::new(value["path"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(worktree.join("from-linear-cli.txt")).unwrap(),
        "linear"
    );
    let request = server.join().unwrap();
    assert!(request
        .to_ascii_lowercase()
        .contains("authorization: test-key"));
    assert!(request.contains("ENG-123"));
}

#[cfg(unix)]
#[test]
fn linear_task_cli_refuses_a_settled_issue() {
    let (repo, _gh, _root) = task_cli_fixture("printf should-not-run > settled.txt");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), repo.path());
    let (endpoint, server) = linear_mock_server(
        r#"{"data":{"issue":{"identifier":"ENG-123","title":"Done","description":"","url":"https://linear.app/x/ENG-123","state":{"name":"Done","type":"completed"}}}}"#
            .to_string(),
    );
    std::fs::write(
        home.path().join("config.json"),
        serde_json::json!({
            "linear": {
                "endpoint": endpoint,
                "apiKeyEnv": "BATON_TEST_LINEAR_CLI_SETTLED_KEY"
            }
        })
        .to_string(),
    )
    .unwrap();
    std::env::set_var("BATON_TEST_LINEAR_CLI_SETTLED_KEY", "test-key");
    let task = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["task", "--linear", "ENG-123", "--json"])
        .current_dir(repo.path())
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    std::env::remove_var("BATON_TEST_LINEAR_CLI_SETTLED_KEY");
    assert!(!task.status.success());
    assert!(
        String::from_utf8_lossy(&task.stderr).contains("only open issues become tasks"),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let worktrees = std::process::Command::new("git")
        .args(["worktree", "list"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&worktrees.stdout).contains("linear-eng-123"),
        "a settled issue must not create a worktree"
    );
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn task_cli_runs_a_trusted_setup_in_the_new_worktree() {
    let (repo, gh, root) = task_cli_fixture("printf cli > from-cli-setup.txt");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), repo.path());

    let task = run_task_cli(home.path(), repo.path(), &gh);
    assert!(
        task.status.success(),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&task.stdout).unwrap();
    assert_eq!(value["setup"]["status"], "completed");
    assert_eq!(value["setup"]["commands"][0]["exit_code"], 0);
    let worktree = Path::new(value["path"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(worktree.join("from-cli-setup.txt")).unwrap(),
        "cli"
    );

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "project.setup"
                && event.actor == "local_cli"
                && event.result == "completed"
                && event.target.as_deref() == Some(root.as_str())
        }),
        "{audit:?}"
    );
}

#[cfg(unix)]
fn setup_repository(command: &str) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "task@example.com"]);
    git(&["config", "user.name", "task"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.path().join("README.md"), "# task\n").unwrap();
    std::fs::write(
        repo.path().join("baton.json"),
        serde_json::json!({ "worktree": { "setup": [command] } }).to_string(),
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    repo
}

#[cfg(unix)]
fn run_worktrees_create(home: &Path, repos: &[&Path]) -> std::process::Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_baton"));
    command.args(["worktrees", "create", "Task", "--json"]);
    for repo in repos {
        command.args(["--repo", repo.to_str().unwrap()]);
    }
    command.env("BATON_HOME", home).output().unwrap()
}

#[cfg(unix)]
#[test]
fn worktrees_create_runs_each_trusted_setup_in_its_checkout() {
    let first = setup_repository("printf first > from-task-folder.txt");
    let second = setup_repository("printf second > from-task-folder.txt");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), first.path());
    trust_task_project(home.path(), second.path());

    let output = run_worktrees_create(home.path(), &[first.path(), second.path()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let repositories = value["repositories"].as_array().unwrap();
    for (index, expected) in ["first", "second"].iter().enumerate() {
        let checkout = Path::new(repositories[index]["path"].as_str().unwrap());
        assert_eq!(
            std::fs::read_to_string(checkout.join("from-task-folder.txt")).unwrap(),
            *expected
        );
        assert_eq!(value["setup"][index]["status"], "completed");
    }

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    for repo in [first.path(), second.path()] {
        let root = baton::worktree::project_identity_root(repo)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            audit.iter().any(|event| {
                event.action == "project.setup"
                    && event.actor == "local_cli"
                    && event.result == "completed"
                    && event.target.as_deref() == Some(root.as_str())
            }),
            "{root}: {audit:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn worktrees_create_skips_an_unreadable_repository_and_names_it() {
    let first = setup_repository("true");
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("missing-repo");
    let plain = home.path().join("plain-dir");
    std::fs::create_dir_all(&plain).unwrap();

    let output = run_worktrees_create(
        home.path(),
        &[first.path(), missing.as_path(), plain.as_path()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["repositories"].as_array().unwrap().len(), 1);
    let skipped = value["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2, "{value}");
    assert_eq!(skipped[0]["source"], missing.display().to_string());
    assert!(
        skipped[0]["reason"]
            .as_str()
            .unwrap()
            .contains("No such file or directory"),
        "{value}"
    );
    assert_eq!(skipped[1]["source"], plain.display().to_string());
    assert!(
        skipped[1]["reason"]
            .as_str()
            .unwrap()
            .contains("not a git repository"),
        "{value}"
    );

    let refused = run_worktrees_create(home.path(), &[missing.as_path()]);
    assert!(
        !refused.status.success(),
        "a plan with no readable repository must fail"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("at least one readable repository"),
        "{stderr}"
    );
    assert!(stderr.contains(&missing.display().to_string()), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_failed_task_folder_setup_retries_on_the_next_turn() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let fail_marker = home.path().join("fail-once");
    let command = format!(
        "if [ ! -f {0} ]; then touch {0}; exit 7; else printf retried > from-task-folder.txt; fi",
        fail_marker.display()
    );
    let repo = setup_repository(&command);
    trust_task_project(home.path(), repo.path());

    let failed = run_worktrees_create(home.path(), &[repo.path()]);
    assert!(
        !failed.status.success(),
        "the first setup must fail: {}",
        String::from_utf8_lossy(&failed.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(value["setup"][0]["status"], "failed", "{value}");
    let folder = std::path::PathBuf::from(value["path"].as_str().unwrap());
    let checkout = std::path::PathBuf::from(value["repositories"][0]["path"].as_str().unwrap());
    assert!(
        baton::project_setup::pending_setup(home.path(), &checkout)
            .unwrap()
            .is_some(),
        "the failed setup leaves a durable marker"
    );

    let fake_bin = home.path().join("fake-bin");
    std::fs::create_dir_all(&fake_bin).unwrap();
    let fake = fake_bin.join("codex");
    std::fs::write(
        &fake,
        r#"#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

def send(value):
    print(json.dumps(value), flush=True)

native = f"fake-{os.getpid()}"
turns = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        turn = f"turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": native, "turnId": turn, "itemId": "m", "delta": "OK"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": native, "turn": {"id": turn, "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": "OK"}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let exec = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "--cwd",
            folder.to_str().unwrap(),
            "exec",
            "-p",
            "codex",
            "--no-handoff",
            "--json",
            "hello",
        ])
        .env("BATON_HOME", home.path())
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(
        exec.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&exec.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("from-task-folder.txt")).unwrap(),
        "retried"
    );
    assert!(
        baton::project_setup::pending_setup(home.path(), &checkout)
            .unwrap()
            .is_none(),
        "the successful retry clears the marker"
    );
}

#[cfg(unix)]
#[test]
fn worktrees_create_stops_after_a_failed_repository_setup() {
    let first = setup_repository("exit 7");
    let second = setup_repository("printf second > from-task-folder.txt");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), first.path());
    trust_task_project(home.path(), second.path());

    let output = run_worktrees_create(home.path(), &[first.path(), second.path()]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("repository setup failed"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let repositories = value["repositories"].as_array().unwrap();
    assert_eq!(value["setup"][0]["status"], "failed");
    assert_eq!(value["setup"][1]["status"], "skipped");
    assert_eq!(value["setup"][1]["reason"], "not_run");
    let second_checkout = Path::new(repositories[1]["path"].as_str().unwrap());
    assert!(!second_checkout.join("from-task-folder.txt").exists());
}

#[cfg(unix)]
fn ship_repository(root: &Path, name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let repo = tempfile::tempdir().unwrap();
    let bare = root.join(format!("{name}.git"));
    let git = |cwd: &Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(root, &["init", "--bare", "-q", bare.to_str().unwrap()]);
    git(repo.path(), &["init", "-q", "-b", "main"]);
    git(repo.path(), &["config", "user.email", "ship@example.com"]);
    git(repo.path(), &["config", "user.name", "ship"]);
    git(repo.path(), &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.path().join("README.md"), format!("# {name}\n")).unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "init"]);
    git(
        repo.path(),
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    git(repo.path(), &["push", "-q", "-u", "origin", "main"]);
    (repo, bare)
}

#[cfg(unix)]
fn run_worktrees_ship(home: &Path, folder: &Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["worktrees", "ship", folder.to_str().unwrap(), "--json"])
        .env("BATON_HOME", home)
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn worktrees_ship_commits_and_pushes_every_checkout() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (first, first_bare) = ship_repository(root.path(), "first");
    let (second, second_bare) = ship_repository(root.path(), "second");
    let created = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "worktrees",
            "create",
            "Ship task",
            "--repo",
            first.path().to_str().unwrap(),
            "--repo",
            second.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let record: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    let folder = Path::new(record["path"].as_str().unwrap());
    let first_checkout = Path::new(record["repositories"][0]["path"].as_str().unwrap());
    std::fs::write(first_checkout.join("work.txt"), "work\n").unwrap();

    let output = run_worktrees_ship(home.path(), folder);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "shipped");
    let branch = record["branch"].as_str().unwrap();
    for bare in [&first_bare, &second_bare] {
        let output = std::process::Command::new("git")
            .args([
                "-C",
                bare.to_str().unwrap(),
                "rev-parse",
                "--verify",
                &format!("refs/heads/{branch}"),
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", bare.display());
    }
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    assert!(
        audit
            .iter()
            .any(|event| event.action == "git.commit" && event.actor == "local_cli"),
        "{audit:?}"
    );
    assert!(
        audit
            .iter()
            .filter(|event| event.action == "git.push" && event.actor == "local_cli")
            .count()
            >= 2,
        "{audit:?}"
    );
}

#[cfg(unix)]
#[test]
fn worktrees_ship_stops_before_later_checkouts_after_a_failure() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (first, _) = ship_repository(root.path(), "first");
    let (second, second_bare) = ship_repository(root.path(), "second");
    let created = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "worktrees",
            "create",
            "Ship task",
            "--repo",
            first.path().to_str().unwrap(),
            "--repo",
            second.path().to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(created.status.success());
    let record: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    let folder = Path::new(record["path"].as_str().unwrap());
    let first_checkout = Path::new(record["repositories"][0]["path"].as_str().unwrap());
    std::fs::write(first_checkout.join("work.txt"), "work\n").unwrap();
    let missing = root.path().join("missing.git");
    let output = std::process::Command::new("git")
        .args([
            "-C",
            first_checkout.to_str().unwrap(),
            "remote",
            "set-url",
            "origin",
            missing.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());

    let output = run_worktrees_ship(home.path(), folder);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("repository ship failed"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "failed");
    assert_eq!(value["repositories"][0]["status"], "failed");
    assert_eq!(value["repositories"][1]["status"], "not run");
    let branch = record["branch"].as_str().unwrap();
    let output = std::process::Command::new("git")
        .args([
            "-C",
            second_bare.to_str().unwrap(),
            "rev-parse",
            "--verify",
            &format!("refs/heads/{branch}"),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[cfg(unix)]
fn fake_pr_gh(root: &Path, fail_marker: bool) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let gh = root.join("fake-gh-pr");
    let create = if fail_marker {
        r#"    if [ -f "$PWD/fail-here" ]; then printf 'create failed\n' >&2; exit 1; fi
    printf 'https://github.com/example/repo/pull/42\n'
    exit 0"#
    } else {
        r#"    printf 'https://github.com/example/repo/pull/42\n'
    exit 0"#
    };
    std::fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
set -eu
case "$1 $2" in
  "repo view")
    printf '%s\n' '{{"defaultBranchRef":{{"name":"main"}},"nameWithOwner":"example/repo"}}'
    exit 0
    ;;
  "pr view")
    printf 'no pull requests found for branch\n' >&2
    exit 1
    ;;
  "pr create")
{create}
    ;;
esac
exit 1
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    gh
}

#[cfg(unix)]
fn create_pr_task_folder(
    home: &Path,
    first: &Path,
    second: &Path,
) -> (serde_json::Value, std::path::PathBuf) {
    let created = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "worktrees",
            "create",
            "PR task",
            "--repo",
            first.to_str().unwrap(),
            "--repo",
            second.to_str().unwrap(),
            "--json",
        ])
        .env("BATON_HOME", home)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let record: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    let folder = std::path::PathBuf::from(record["path"].as_str().unwrap());
    let branch = record["branch"].as_str().unwrap().to_string();
    for repository in record["repositories"].as_array().unwrap() {
        let checkout = Path::new(repository["path"].as_str().unwrap());
        std::fs::write(checkout.join("pr.txt"), "pr\n").unwrap();
        for args in [
            ["add", "."].as_slice(),
            ["commit", "-qm", "Add pr"].as_slice(),
        ] {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(checkout)
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", checkout.display());
        }
        let output = std::process::Command::new("git")
            .args(["push", "-q", "origin", branch.as_str()])
            .current_dir(checkout)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", checkout.display());
    }
    (record, folder)
}

#[cfg(unix)]
#[test]
fn worktrees_pr_opens_one_pull_request_per_checkout() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (first, _) = ship_repository(root.path(), "first");
    let (second, _) = ship_repository(root.path(), "second");
    let (record, folder) = create_pr_task_folder(home.path(), first.path(), second.path());
    let gh = fake_pr_gh(root.path(), false);

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["worktrees", "pr", folder.to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .env("BATON_GH_BIN", &gh)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "created");
    assert_eq!(value["repositories"].as_array().unwrap().len(), 2);
    for row in value["repositories"].as_array().unwrap() {
        assert_eq!(row["status"], "created");
        assert_eq!(row["url"], "https://github.com/example/repo/pull/42");
    }
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|event| event.action == "git.pr" && event.actor == "local_cli")
            .count(),
        2,
        "{audit:?}"
    );
    assert_eq!(
        record["branch"].as_str().unwrap(),
        value["branch"].as_str().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn worktrees_pr_stops_after_a_failed_create() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (first, _) = ship_repository(root.path(), "first");
    let (second, _) = ship_repository(root.path(), "second");
    let (record, folder) = create_pr_task_folder(home.path(), first.path(), second.path());
    let first_checkout = std::path::Path::new(record["repositories"][0]["path"].as_str().unwrap());
    std::fs::write(first_checkout.join("fail-here"), "fail\n").unwrap();
    let gh = fake_pr_gh(root.path(), true);

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["worktrees", "pr", folder.to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .env("BATON_GH_BIN", &gh)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("pull request creation failed"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "failed");
    assert_eq!(value["repositories"][0]["status"], "failed");
    assert_eq!(value["repositories"][1]["status"], "not run");
}

#[cfg(unix)]
fn policy_fixture(root: &Path, body: &str) -> std::path::PathBuf {
    let path = root.join("policy.json");
    std::fs::write(&path, body).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn policy_check_reports_a_locked_keymap() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let path = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{"locked":true,"bindings":{"expand_diffs":"ctrl+x"}}}}"#,
    );

    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "check", path.to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["keymap"]["locked"], true);
    assert_eq!(value["keymap"]["bindings"]["expand_diffs"], "ctrl+x");

    let text = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "check", path.to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("keymap | locked"), "{text}");
    assert!(
        text.contains("keymap binding | expand_diffs=ctrl+x"),
        "{text}"
    );

    let empty = root.path().join("empty.json");
    std::fs::write(
        &empty,
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"keymap":{}}}"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "check", empty.to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("must set locked or bindings"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn policy_check_accepts_and_refuses_a_file() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let valid = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":true}},"limits":{"maxPermissionMode":"acceptEdits","allowedProviders":["codex"],"updates":{"feedUrl":"https://updates.example.com/manifest.json"}}}"#,
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "check", valid.to_str().unwrap(), "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["organization"], "Example Corp");
    assert_eq!(value["maxPermissionMode"], "acceptEdits");
    assert_eq!(value["settings"]["defaultMode"]["value"], "single");
    assert_eq!(value["allowedProviders"][0], "codex");
    assert_eq!(value["allowConfiguredAgents"], false);
    assert_eq!(
        value["updates"]["feedUrl"],
        "https://updates.example.com/manifest.json"
    );

    let text = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "check", valid.to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("allowed providers | codex"), "{text}");
    assert!(text.contains("configured agents | denied"), "{text}");
    assert!(
        text.contains("updates | auto | https://updates.example.com/manifest.json"),
        "{text}"
    );

    let invalid = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{},"extra":true}"#,
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "check", invalid.to_str().unwrap()])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("invalid policy JSON"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn policy_show_reports_the_installed_policy() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let policy = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":true}},"limits":{"maxPermissionMode":"default","allowedProviders":["codex"]}}"#,
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["policy", "show", "--json"])
        .env("BATON_HOME", home.path())
        .env("BATON_POLICY_FILE", &policy)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["organization"], "Example Corp");
    assert_eq!(value["maxPermissionMode"], "default");
    assert_eq!(value["settings"]["defaultMode"]["value"], "single");
    assert_eq!(value["settings"]["defaultMode"]["locked"], true);
    assert_eq!(value["allowedProviders"][0], "codex");
    assert_eq!(value["allowConfiguredAgents"], false);
    assert_eq!(value["source"], policy.to_string_lossy().as_ref());
    assert_eq!(value["fingerprint"].as_str().unwrap().len(), 64);
}

#[cfg(unix)]
#[test]
fn a_policy_can_refuse_update() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let policy = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"updates":{"mode":"off"}}}"#,
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .env("BATON_HOME", home.path())
        .env("BATON_POLICY_FILE", &policy)
        .args(["update"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Example Corp policy disables updates"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn a_policy_can_refuse_remote_commands() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let policy = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowRemote":false}}"#,
    );
    for args in [
        vec!["serve"],
        vec!["exec", "--ssh", "nowhere", "hi"],
        vec!["host", "start"],
        vec!["worktrees", "--ssh", "nowhere", "--json"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
            .env("BATON_HOME", home.path())
            .env("BATON_POLICY_FILE", &policy)
            .args(&args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Example Corp policy disables remote access"),
            "{args:?}: {stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_provider_allowlist_refuses_exec_before_the_harness_starts() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let work = root.path().join("work");
    let bin = root.path().join("bin");
    for path in [&home, &work, &bin] {
        std::fs::create_dir_all(path).unwrap();
    }
    let policy = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"allowedProviders":["codex"]}}"#,
    );
    let marker = root.path().join("claude-ran");
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        "#!/bin/sh\nprintf 'ran\\n' > \"$BATON_CLAUDE_MARKER\"\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .current_dir(&work)
        .env("BATON_HOME", &home)
        .env("BATON_POLICY_FILE", &policy)
        .env("BATON_CLAUDE_MARKER", &marker)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .args(["exec", "-p", "claude", "hi"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Example Corp policy allows codex; claude is not available"),
        "{stderr}"
    );
    assert!(!marker.exists(), "the denied harness must not start");
}

#[cfg(unix)]
#[test]
fn a_policy_cap_refuses_yolo_before_a_turn() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let policy = policy_fixture(
        root.path(),
        r#"{"schemaVersion":1,"organization":"Example Corp","limits":{"maxPermissionMode":"default"}}"#,
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["--yolo", "exec", "hi"])
        .env("BATON_HOME", home.path())
        .env("BATON_POLICY_FILE", &policy)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("Example Corp policy caps permission mode at default"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn task_cli_skips_an_untrusted_setup_config() {
    let (repo, gh, _root) = task_cli_fixture("printf cli > should-not-run.txt");
    let home = tempfile::tempdir().unwrap();

    let task = run_task_cli(home.path(), repo.path(), &gh);
    assert!(
        task.status.success(),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&task.stdout).unwrap();
    assert_eq!(value["setup"]["status"], "skipped");
    assert_eq!(value["setup"]["reason"], "untrusted");
    let worktree = Path::new(value["path"].as_str().unwrap());
    assert!(!worktree.join("should-not-run.txt").exists());
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert!(!store
        .list_audit_events(20)
        .unwrap()
        .iter()
        .any(|event| event.action == "project.setup"));
}

#[cfg(unix)]
#[test]
fn task_cli_fails_after_a_trusted_setup_command_fails() {
    let (repo, gh, root) = task_cli_fixture("exit 7");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), repo.path());

    let task = run_task_cli(home.path(), repo.path(), &gh);
    assert!(!task.status.success());
    assert!(
        String::from_utf8_lossy(&task.stderr).contains("task setup failed"),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&task.stdout).unwrap();
    assert_eq!(value["setup"]["status"], "failed");
    assert_eq!(value["setup"]["commands"][0]["exit_code"], 7);
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let audit = store.list_audit_events(20).unwrap();
    assert!(
        audit.iter().any(|event| {
            event.action == "project.setup"
                && event.actor == "local_cli"
                && event.result == "failed"
                && event.target.as_deref() == Some(root.as_str())
        }),
        "{audit:?}"
    );
}

#[cfg(unix)]
#[test]
fn task_cli_reports_the_worktree_when_the_store_is_owned() {
    let (repo, gh, _root) = task_cli_fixture("printf owned > should-not-run.txt");
    let home = tempfile::tempdir().unwrap();
    trust_task_project(home.path(), repo.path());
    let host_id = "8f735b3f-09f3-4f05-89d2-bc47bb8f8d65";
    let store = BatonStore::open_hosted(&home.path().join("baton.sqlite"), host_id).unwrap();
    let outcome =
        baton::claim::acquire(&store, home.path(), host_id, &baton::claim::SystemProbe).unwrap();
    assert!(matches!(outcome, baton::claim::ClaimOutcome::Claimed(_)));

    let task = run_task_cli(home.path(), repo.path(), &gh);
    assert!(
        task.status.success(),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&task.stdout).unwrap();
    assert_eq!(value["setup"]["status"], "skipped");
    assert_eq!(value["setup"]["reason"], "store_unavailable");
    let worktree = Path::new(value["path"].as_str().unwrap());
    assert!(worktree.is_dir(), "the created worktree is still reported");
    assert!(!worktree.join("should-not-run.txt").exists());
    assert!(store.release_host_claim(host_id).unwrap());
}

#[test]
fn projects_json_lists_recent_projects_and_limit() {
    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    store
        .create_thread(NewThread {
            title: "first".to_string(),
            cwd: first.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    let newer = store
        .create_thread(NewThread {
            title: "second".to_string(),
            cwd: second.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2, "{projects:?}");
    assert_eq!(
        projects[0]["path"],
        second.path().to_string_lossy().to_string()
    );
    assert_eq!(projects[0]["latest_thread"], newer.id);
    assert_eq!(projects[0]["latest_title"], "second");
    assert_eq!(projects[0]["threads"], 1);
    assert_eq!(
        projects[1]["path"],
        first.path().to_string_lossy().to_string()
    );

    let limited = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json", "--limit", "1"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(limited.status.success());
    let value: serde_json::Value = serde_json::from_slice(&limited.stdout).unwrap();
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["latest_thread"], newer.id);

    let plain = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("projects")
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(plain.status.success());
    let text = String::from_utf8_lossy(&plain.stdout);
    assert!(text.contains("second"), "{text}");
    assert!(text.contains("1 threads"), "{text}");
}

#[test]
fn projects_json_marks_a_missing_root() {
    let home = tempfile::tempdir().unwrap();
    let gone = tempfile::tempdir().unwrap();
    let gone_path = gone.path().to_path_buf();
    drop(gone);
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    store
        .create_thread(NewThread {
            title: "gone".to_string(),
            cwd: gone_path.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["projects", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let projects = value["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["path"], gone_path.to_string_lossy().to_string());
    assert_eq!(projects[0]["missing"], true);

    let plain = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("projects")
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(plain.status.success());
    let text = String::from_utf8_lossy(&plain.stdout);
    assert!(text.contains("missing"), "{text}");
}

#[test]
fn threads_json_reports_pinned() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "pinned".to_string(),
            cwd: work.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    let newer = store
        .create_thread(NewThread {
            title: "newer".to_string(),
            cwd: work.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    store.set_thread_pinned(&thread.id, true).unwrap();
    std::fs::write(
        home.path().join("config.json"),
        r#"{"profiles":{"claude":{"work":{"mode":"subscription"}}},"defaultModels":{"claude":"provider-model","claude/work":"profile-model"}}"#,
    )
    .unwrap();
    store
        .set_thread_profile(&thread.id, ProviderId::Claude, "work")
        .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", work.path().to_str().unwrap(), "threads", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows[0]["thread_id"], thread.id);
    assert_eq!(rows[0]["pinned"], true);
    assert_eq!(
        rows[0]["provider_key"], "claude",
        "the JSON carries the stored provider name"
    );
    assert_eq!(rows[0]["profile"], "work");
    assert_eq!(
        rows[0]["model"], "profile-model",
        "the pinned profile's default model wins"
    );
    assert_eq!(rows[1]["profile"], serde_json::Value::Null);
    assert_eq!(rows[1]["model"], "provider-model");
    assert_eq!(
        rows[0]["pin_order_key"].as_str(),
        store
            .get_thread(&thread.id)
            .unwrap()
            .unwrap()
            .pin_order_key
            .as_deref()
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", work.path().to_str().unwrap(), "status", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["thread_id"], newer.id);
}

#[test]
fn threads_json_detached_session_follows_the_global_profile() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "detached".to_string(),
            cwd: work.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &thread.id,
            ProviderId::Codex,
            "native",
            None,
            None,
            Some(""),
        )
        .unwrap();
    std::fs::write(
        home.path().join("config.json"),
        r#"{"profiles":{"codex":{"personal":{"mode":"subscription"}}},"activeProfiles":{"codex":"personal"},"defaultModels":{"codex":"entry-model","codex/personal":"personal-model"}}"#,
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", work.path().to_str().unwrap(), "threads", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        rows[0]["profile"], "personal",
        "a detached session marker is not a provider-entry pin"
    );
    assert_eq!(rows[0]["model"], "personal-model");
}

#[test]
fn threads_json_hides_archived_until_all() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let older = store
        .create_thread(NewThread {
            title: "older".to_string(),
            cwd: work.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    let shelved = store
        .create_thread(NewThread {
            title: "shelved".to_string(),
            cwd: work.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    store.archive_thread(&shelved.id).unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", work.path().to_str().unwrap(), "threads", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["thread_id"], older.id);
    assert!(rows[0]["archived_at"].is_null());

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "-C",
            work.path().to_str().unwrap(),
            "threads",
            "--json",
            "--all",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(rows
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["thread_id"] == shelved.id && row["archived_at"].is_string()));

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", work.path().to_str().unwrap(), "status", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        status["thread_id"], older.id,
        "an archived thread is not the default status"
    );
}

#[test]
fn agents_json_reports_subagent_rows_for_a_thread() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "agents".to_string(),
            cwd: work.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    store
        .add_subagent(
            &thread.id,
            2,
            "claude",
            Some("toolu_1"),
            "Explore",
            Some("Find the parser"),
            Some("high"),
            "done",
            "2026-01-01T00:00:00Z",
            Some("2026-01-01T00:01:00Z"),
        )
        .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-t", &thread.id, "agents", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["thread_id"], thread.id);
    assert_eq!(value["subagents"][0]["name"], "Explore");
    assert_eq!(value["subagents"][0]["status"], "done");
    assert_eq!(value["subagents"][0]["turn"], 2);
    assert_eq!(value["subagents"][0]["call_id"], "toolu_1");

    let missing = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["agents"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("needs a thread id"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

#[test]
fn agents_all_reports_every_thread_with_titles() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let mut threads = Vec::new();
    for title in ["first project", "second project"] {
        let thread = store
            .create_thread(NewThread {
                title: title.to_string(),
                cwd: work.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .add_subagent(
                &thread.id,
                1,
                "claude",
                Some("toolu_1"),
                "Explore",
                Some("Find the parser"),
                None,
                "done",
                "2026-01-01T00:00:00Z",
                None,
            )
            .unwrap();
        threads.push(thread);
    }

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["agents", "--all", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = value["subagents"].as_array().expect("subagent rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["thread_title"], "second project");
    assert_eq!(rows[0]["thread_id"], threads[1].id);
    assert_eq!(rows[1]["thread_title"], "first project");

    let text = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["agents", "--all"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("2 subagent(s) across every thread"), "{text}");
    assert!(text.contains("second project"), "{text}");
    assert!(text.contains("first project"), "{text}");

    let conflict = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-t", &threads[0].id, "agents", "--all"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr).contains("cannot be combined"),
        "{}",
        String::from_utf8_lossy(&conflict.stderr)
    );
}

#[test]
fn thread_pin_survives_store_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("baton.sqlite");
    let expected;
    {
        let store = BatonStore::open(&path).unwrap();
        let mut ids = Vec::new();
        for title in ["first", "second", "third"] {
            let thread = store
                .create_thread(NewThread {
                    title: title.to_string(),
                    cwd: "/tmp/durable-pins".to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Claude,
                    current_model: None,
                })
                .unwrap();
            store.set_thread_pinned(&thread.id, true).unwrap();
            ids.push(thread.id);
        }
        store
            .move_thread_pin(&ids[1], std::path::Path::new("/tmp/durable-pins"), true)
            .unwrap();
        expected = store
            .list_threads_for_path_display(std::path::Path::new("/tmp/durable-pins"))
            .unwrap()
            .into_iter()
            .map(|thread| (thread.id, thread.pin_order_key))
            .collect::<Vec<_>>();
    }
    let store = BatonStore::open(&path).unwrap();
    assert_eq!(
        store
            .list_threads_for_path_display(std::path::Path::new("/tmp/durable-pins"))
            .unwrap()[0]
            .id,
        expected[0].0
    );
    assert_eq!(
        store
            .list_threads_for_path_display(std::path::Path::new("/tmp/durable-pins"))
            .unwrap()
            .into_iter()
            .map(|thread| (thread.id, thread.pin_order_key))
            .collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn concurrent_pin_moves_serialize_without_duplicate_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("baton.sqlite");
    let store = BatonStore::open(&path).unwrap();
    let mut ids = Vec::new();
    for title in ["first", "second", "third", "fourth"] {
        let thread = store
            .create_thread(NewThread {
                title: title.to_string(),
                cwd: "/tmp/concurrent-pins".to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store.set_thread_pinned(&thread.id, true).unwrap();
        ids.push(thread.id);
    }

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let first_store = BatonStore::open(&path).unwrap();
    let second_store = BatonStore::open(&path).unwrap();
    let first_id = ids[0].clone();
    let second_id = ids[1].clone();
    let first_barrier = barrier.clone();
    let second_barrier = barrier;
    let first = std::thread::spawn(move || {
        first_barrier.wait();
        first_store.move_thread_pin(
            &first_id,
            std::path::Path::new("/tmp/concurrent-pins"),
            true,
        )
    });
    let second = std::thread::spawn(move || {
        second_barrier.wait();
        second_store.move_thread_pin(
            &second_id,
            std::path::Path::new("/tmp/concurrent-pins"),
            true,
        )
    });
    assert_eq!(first.join().unwrap().unwrap(), PinMoveOutcome::Moved);
    assert_eq!(second.join().unwrap().unwrap(), PinMoveOutcome::Moved);

    let display = BatonStore::open(&path)
        .unwrap()
        .list_threads_for_path_display(std::path::Path::new("/tmp/concurrent-pins"))
        .unwrap();
    let order = display
        .iter()
        .map(|thread| thread.id.as_str())
        .collect::<Vec<_>>();
    assert!(
        order
            == vec![
                ids[3].as_str(),
                ids[2].as_str(),
                ids[1].as_str(),
                ids[0].as_str()
            ]
            || order
                == vec![
                    ids[3].as_str(),
                    ids[1].as_str(),
                    ids[0].as_str(),
                    ids[2].as_str()
                ],
        "{order:?}"
    );
    let mut keys = display
        .into_iter()
        .filter_map(|thread| thread.pin_order_key)
        .collect::<Vec<_>>();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), ids.len());
}

#[test]
fn thread_reasoning_effort_persists_and_forks() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "effort".to_string(),
            cwd: "/tmp/project".to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store.set_thread_effort(&thread.id, Some("high")).unwrap();
    let stored = store.get_thread(&thread.id).unwrap().unwrap();
    assert_eq!(stored.reasoning_effort.as_deref(), Some("high"));

    let fork = store.fork_thread(&thread.id, "effort fork").unwrap();
    assert_eq!(fork.reasoning_effort.as_deref(), Some("high"));

    store.set_thread_effort(&thread.id, None).unwrap();
    assert_eq!(
        store
            .get_thread(&thread.id)
            .unwrap()
            .unwrap()
            .reasoning_effort,
        None
    );
}

#[test]
fn store_fork_keeps_the_stored_provider_name() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "agent thread".into(),
            cwd: "/tmp/project".into(),
            provider_key: Some(baton::types::ProviderKey::parse("my-agent").unwrap()),
            current_provider: ProviderId::Claude,
            current_model: Some("m-1".into()),
        })
        .unwrap();
    assert_eq!(source.provider_key.as_str(), "my-agent");
    assert_eq!(source.current_provider, ProviderId::Claude);

    let forked = store.fork_thread(&source.id, "agent fork").unwrap();
    assert_eq!(
        forked.provider_key.as_str(),
        "my-agent",
        "a fork keeps the name a configured agent thread was started with"
    );
    let stored = store.get_thread(&forked.id).unwrap().unwrap();
    assert_eq!(stored.provider_key.as_str(), "my-agent");
}

#[test]
fn exec_refuses_effort_on_a_harness_without_a_level() {
    let home = tempfile::tempdir().unwrap();
    let thread = {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        store
            .create_thread(NewThread {
                title: "antigravity thread".into(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: Some(baton::types::ProviderKey::from_stored("antigravity")),
                current_provider: ProviderId::Antigravity,
                current_model: Some("m-1".into()),
            })
            .unwrap()
    };

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["exec", "-t", &thread.id, "--effort", "high", "hi"])
        .env("BATON_HOME", home.path())
        .current_dir(home.path())
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "an Antigravity thread must refuse --effort: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("antigravity does not support --effort"),
        "the refusal names the harness: {stderr}"
    );

    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    let stored = store.get_thread(&thread.id).unwrap().unwrap();
    assert_eq!(
        stored.reasoning_effort, None,
        "a refused --effort must not be stored on the thread"
    );
}

#[test]
fn store_fork_copies_conversation_and_config_but_not_sessions() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "source".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("model-1".into()),
        })
        .unwrap();
    store
        .set_thread_permission_mode(&source.id, PermissionMode::Plan)
        .unwrap();
    store
        .set_thread_goal(&source.id, Some("ship the fork"), true)
        .unwrap();
    store.set_thread_role(&source.id, Some("reviewer")).unwrap();
    store
        .add_message(
            &source.id,
            1,
            "user",
            Some("codex"),
            Some("model-1"),
            "hello",
        )
        .unwrap();
    store
        .add_message(
            &source.id,
            1,
            "assistant",
            Some("codex"),
            Some("model-1"),
            "hi",
        )
        .unwrap();
    store
        .add_message(&source.id, 1, "tool", Some("codex"), None, "✓ shell ls")
        .unwrap();
    store
        .start_turn_record(&source.id, 1, ProviderId::Codex, Some("model-1"))
        .unwrap();
    store
        .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .upsert_provider_session(
            &source.id,
            ProviderId::Codex,
            "native-source",
            Some("model-1".into()),
            None,
        )
        .unwrap();

    let forked = store.fork_thread(&source.id, "branched").unwrap();

    assert_ne!(forked.id, source.id);
    assert_eq!(forked.title, "branched");
    assert_eq!(forked.cwd, source.cwd);
    assert_eq!(forked.current_provider, ProviderId::Codex);
    assert_eq!(forked.current_model.as_deref(), Some("model-1"));
    assert_eq!(forked.permission_mode, PermissionMode::Plan);
    assert_eq!(forked.goal.as_deref(), Some("ship the fork"));
    assert!(forked.goal_paused);
    assert_eq!(forked.role.as_deref(), Some("reviewer"));
    let source_messages = store.list_messages(&source.id).unwrap();
    let forked_messages = store.list_messages(&forked.id).unwrap();
    assert_eq!(forked_messages.len(), source_messages.len());
    assert_eq!(
        forked_messages
            .iter()
            .map(|message| (message.turn, message.role.as_str(), message.text.as_str()))
            .collect::<Vec<_>>(),
        source_messages
            .iter()
            .map(|message| (message.turn, message.role.as_str(), message.text.as_str()))
            .collect::<Vec<_>>()
    );
    assert!(store
        .get_provider_session(&forked.id, ProviderId::Codex)
        .unwrap()
        .is_none());
    let forked_turns = store.list_turn_records(&forked.id).unwrap();
    assert_eq!(forked_turns.len(), 1);
    assert_eq!(forked_turns[0].phase, TurnPhase::Completed);
    assert_eq!(store.next_turn_number(&forked.id).unwrap(), 2);
    assert_eq!(
        store.list_messages(&source.id).unwrap().len(),
        source_messages.len()
    );
}

#[test]
fn store_fork_can_stop_at_a_completed_turn() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "source".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("model-1".into()),
        })
        .unwrap();
    for turn in 1..=2 {
        store
            .add_message(
                &source.id,
                turn,
                "user",
                Some("codex"),
                Some("model-1"),
                &format!("user {turn}"),
            )
            .unwrap();
        store
            .add_message(
                &source.id,
                turn,
                "assistant",
                Some("codex"),
                Some("model-1"),
                &format!("assistant {turn}"),
            )
            .unwrap();
        store
            .start_turn_record(&source.id, turn, ProviderId::Codex, Some("model-1"))
            .unwrap();
        store
            .finish_turn_record(&source.id, turn, TurnPhase::Completed, None)
            .unwrap();
    }
    store
        .set_turn_provider_id(&source.id, 1, "provider-turn-1")
        .unwrap();
    store
        .set_turn_provider_id(&source.id, 2, "provider-turn-2")
        .unwrap();
    store
        .start_turn_record(&source.id, 3, ProviderId::Codex, Some("model-1"))
        .unwrap();

    assert_eq!(
        store.fork_provider_turn_id(&source.id, Some(1)).unwrap(),
        Some("provider-turn-1".into())
    );
    assert_eq!(
        store.fork_provider_turn_id(&source.id, Some(2)).unwrap(),
        Some("provider-turn-2".into())
    );
    assert!(store.fork_provider_turn_id(&source.id, None).is_err());
    assert!(store.fork_provider_turn_id(&source.id, Some(3)).is_err());
    assert!(store.fork_provider_turn_id(&source.id, Some(99)).is_err());

    let first = store
        .fork_thread_through_turn(&source.id, "through one", Some(1))
        .unwrap();
    let first_messages = store.list_messages(&first.id).unwrap();
    assert_eq!(first_messages.len(), 2);
    assert!(first_messages.iter().all(|message| message.turn == 1));
    assert_eq!(store.list_turn_records(&first.id).unwrap().len(), 1);
    assert_eq!(store.next_turn_number(&first.id).unwrap(), 2);

    let second = store
        .fork_thread_through_turn(&source.id, "through two", Some(2))
        .unwrap();
    assert_eq!(store.list_messages(&second.id).unwrap().len(), 4);
    assert_eq!(store.list_turn_records(&second.id).unwrap().len(), 2);
    assert_eq!(store.next_turn_number(&second.id).unwrap(), 3);

    assert!(store.fork_thread(&source.id, "whole").is_err());
    assert!(store
        .fork_thread_through_turn(&source.id, "open cutoff", Some(3))
        .is_err());
    assert!(store
        .fork_thread_through_turn(&source.id, "missing cutoff", Some(99))
        .is_err());
}

#[test]
fn store_fork_from_last_reply_skips_unanswered_tails() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "source".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("model-1".into()),
        })
        .unwrap();
    for (turn, role, text) in [
        (1, "user", "first prompt"),
        (1, "assistant", "first reply"),
        (2, "user", "failed tail prompt"),
        (3, "user", "interrupted tail prompt"),
    ] {
        store
            .add_message(&source.id, turn, role, Some("codex"), Some("model-1"), text)
            .unwrap();
    }
    for (turn, phase, error) in [
        (1, TurnPhase::Completed, None),
        (2, TurnPhase::Failed, Some("fixture failure")),
        (3, TurnPhase::Interrupted, Some("fixture interruption")),
    ] {
        store
            .start_turn_record(&source.id, turn, ProviderId::Codex, Some("model-1"))
            .unwrap();
        store
            .finish_turn_record(&source.id, turn, phase, error)
            .unwrap();
    }
    store
        .set_turn_provider_id(&source.id, 1, "provider-turn-1")
        .unwrap();

    assert_eq!(store.latest_fork_turn(&source.id).unwrap(), 1);
    let first_cutoff = store.latest_fork_cutoff(&source.id).unwrap();
    assert_eq!(first_cutoff.turn, 1);
    assert_eq!(
        store.fork_provider_turn_id(&source.id, None).unwrap(),
        Some("provider-turn-1".into())
    );
    let (forked, cutoff) = store
        .fork_thread_from_last_reply(&source.id, "fork")
        .unwrap();
    assert_eq!(cutoff, 1);
    let messages = store.list_messages(&forked.id).unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| (message.turn, message.role.as_str(), message.text.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "user", "first prompt"), (1, "assistant", "first reply")]
    );
    assert_eq!(
        store
            .list_turn_records(&forked.id)
            .unwrap()
            .iter()
            .map(|turn| (turn.turn, turn.phase))
            .collect::<Vec<_>>(),
        vec![(1, TurnPhase::Completed)]
    );

    for (role, text) in [("user", "newer prompt"), ("assistant", "newer reply")] {
        store
            .add_message(&source.id, 4, role, Some("codex"), Some("model-1"), text)
            .unwrap();
    }
    store
        .start_turn_record(&source.id, 4, ProviderId::Codex, Some("model-1"))
        .unwrap();
    store
        .finish_turn_record(&source.id, 4, TurnPhase::Completed, None)
        .unwrap();
    let fourth_cutoff = store.latest_fork_cutoff(&source.id).unwrap();
    assert_eq!(fourth_cutoff.turn, 4);
    let error = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "stale native fork",
            NativeForkCutoff::Resolved(&first_cutoff),
            false,
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("latest reply turn is 4"), "{error}");

    store
        .add_message(
            &source.id,
            5,
            "user",
            Some("codex"),
            Some("model-1"),
            "tail prompt",
        )
        .unwrap();
    store
        .start_turn_record(&source.id, 5, ProviderId::Codex, Some("model-1"))
        .unwrap();
    store
        .finish_turn_record(&source.id, 5, TurnPhase::Failed, Some("fixture failure"))
        .unwrap();
    let error = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "whole session tail",
            NativeForkCutoff::Resolved(&fourth_cutoff),
            true,
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("latest message turn is 5"), "{error}");

    let explicit = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "explicit native cutoff",
            NativeForkCutoff::Turn(1),
            false,
        )
        .unwrap();
    assert_eq!(store.list_messages(&explicit.id).unwrap().len(), 2);

    store
        .start_turn_record(&source.id, 6, ProviderId::Codex, Some("model-1"))
        .unwrap();
    let error = store.latest_fork_turn(&source.id).unwrap_err().to_string();
    assert!(error.contains("turn is open"), "{error}");
    let before = store.list_threads(None).unwrap().len();
    let error = store
        .fork_thread_from_last_reply(&source.id, "open fork")
        .unwrap_err()
        .to_string();
    assert!(error.contains("turn is open"), "{error}");
    assert_eq!(store.list_threads(None).unwrap().len(), before);
    let error = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "open native fork",
            NativeForkCutoff::Resolved(&fourth_cutoff),
            false,
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("turn is open"), "{error}");
}

#[test]
fn store_native_fork_verifies_the_resolved_cutoff_identity() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "source".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("model-1".into()),
        })
        .unwrap();
    let answer = |text: &str| {
        store
            .add_message(
                &source.id,
                1,
                "user",
                Some("codex"),
                Some("model-1"),
                "prompt",
            )
            .unwrap();
        store
            .add_message(
                &source.id,
                1,
                "assistant",
                Some("codex"),
                Some("model-1"),
                text,
            )
            .unwrap();
        store
            .start_turn_record(&source.id, 1, ProviderId::Codex, Some("model-1"))
            .unwrap();
        store
            .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
            .unwrap();
    };
    answer("first reply");
    let cutoff = store.latest_fork_cutoff(&source.id).unwrap();

    let unchanged = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "unchanged",
            NativeForkCutoff::Resolved(&cutoff),
            false,
        )
        .unwrap();
    assert_eq!(store.list_messages(&unchanged.id).unwrap().len(), 2);

    store.rewind_thread(&source.id, 1).unwrap();
    answer("replacement reply");
    let error = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "replaced",
            NativeForkCutoff::Resolved(&cutoff),
            false,
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("source history changed"), "{error}");

    let fresh = store.latest_fork_cutoff(&source.id).unwrap();
    let replaced = store
        .fork_native_thread_at_cutoff(
            &source.id,
            "re-resolved",
            NativeForkCutoff::Resolved(&fresh),
            false,
        )
        .unwrap();
    assert_eq!(
        store
            .list_messages(&replaced.id)
            .unwrap()
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        vec!["prompt", "replacement reply"]
    );
}

#[test]
fn store_fork_bounds_terminal_output_to_the_cutoff() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "source".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("model-1".into()),
        })
        .unwrap();
    store
        .add_terminal_result(&source.id, "ls", "exit 0", "before.txt")
        .unwrap();
    store
        .add_message(&source.id, 1, "user", Some("codex"), None, "prompt")
        .unwrap();
    store
        .add_message(&source.id, 1, "assistant", Some("codex"), None, "reply")
        .unwrap();
    store
        .start_turn_record(&source.id, 1, ProviderId::Codex, None)
        .unwrap();
    store
        .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .add_terminal_result(&source.id, "pwd", "exit 0", "after.txt")
        .unwrap();

    let (forked, cutoff) = store
        .fork_thread_from_last_reply(&source.id, "bounded")
        .unwrap();
    assert_eq!(cutoff, 1);
    assert_eq!(
        store
            .list_messages(&forked.id)
            .unwrap()
            .iter()
            .map(|message| message.role.as_str())
            .collect::<Vec<_>>(),
        vec!["shell", "shell-output", "user", "assistant"],
        "turn-zero output recorded after the cutoff stays out"
    );

    let whole = store.fork_thread(&source.id, "whole").unwrap();
    assert_eq!(store.list_messages(&whole.id).unwrap().len(), 6);
}

#[test]
fn store_fork_from_last_reply_keeps_an_answered_failed_turn_and_refuses_an_empty_thread() {
    let store = BatonStore::memory().unwrap();
    let answered = store
        .create_thread(NewThread {
            title: "answered failure".into(),
            cwd: "/tmp/answered".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&answered.id, 1, "user", Some("codex"), None, "prompt")
        .unwrap();
    store
        .add_message(
            &answered.id,
            1,
            "assistant",
            Some("codex"),
            None,
            "partial reply",
        )
        .unwrap();
    store
        .start_turn_record(&answered.id, 1, ProviderId::Codex, None)
        .unwrap();
    store
        .finish_turn_record(
            &answered.id,
            1,
            TurnPhase::Failed,
            Some("stopped after replying"),
        )
        .unwrap();

    assert_eq!(store.latest_fork_turn(&answered.id).unwrap(), 1);
    let (forked, cutoff) = store
        .fork_thread_from_last_reply(&answered.id, "answered fork")
        .unwrap();
    assert_eq!(cutoff, 1);
    assert_eq!(store.list_messages(&forked.id).unwrap().len(), 2);

    let unanswered = store
        .create_thread(NewThread {
            title: "unanswered".into(),
            cwd: "/tmp/unanswered".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&unanswered.id, 1, "user", Some("codex"), None, "prompt")
        .unwrap();
    store
        .start_turn_record(&unanswered.id, 1, ProviderId::Codex, None)
        .unwrap();
    store
        .finish_turn_record(&unanswered.id, 1, TurnPhase::Failed, Some("no reply"))
        .unwrap();
    let before = store.list_threads(None).unwrap().len();
    let error = store
        .fork_thread_from_last_reply(&unanswered.id, "empty fork")
        .unwrap_err()
        .to_string();
    assert!(error.contains("no completed assistant reply"), "{error}");
    assert_eq!(store.list_threads(None).unwrap().len(), before);
}

#[test]
fn fork_provider_turn_id_rejects_a_cutoff_from_another_provider() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "switched".into(),
            cwd: "/tmp/switched".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("model-1".into()),
        })
        .unwrap();
    store
        .add_message(
            &source.id,
            1,
            "user",
            Some("codex"),
            Some("model-1"),
            "prompt",
        )
        .unwrap();
    store
        .add_message(
            &source.id,
            1,
            "assistant",
            Some("codex"),
            Some("model-1"),
            "reply",
        )
        .unwrap();
    store
        .start_turn_record(&source.id, 1, ProviderId::Codex, Some("model-1"))
        .unwrap();
    store
        .finish_turn_record(&source.id, 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .set_turn_provider_id(&source.id, 1, "codex-turn")
        .unwrap();
    store
        .set_thread_provider(
            &source.id,
            baton::types::ProviderKey::parse("opencode").unwrap(),
            None,
        )
        .unwrap();

    for cutoff in [Some(1), None] {
        let error = store
            .fork_provider_turn_id(&source.id, cutoff)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("ran on codex") && error.contains("active provider is opencode"),
            "{error}"
        );
    }
}

#[test]
fn store_provider_sessions_per_provider() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "t".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    assert!(store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .is_none());
    store
        .upsert_provider_session(
            &thread.id,
            ProviderId::Codex,
            "native-1",
            Some("gpt-6.1-sol".into()),
            Some("/rollout.jsonl".into()),
        )
        .unwrap();
    store
        .upsert_provider_session(&thread.id, ProviderId::Claude, "session-a", None, None)
        .unwrap();
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .native_session_id,
        "native-1"
    );
    store
        .upsert_provider_session(&thread.id, ProviderId::Codex, "native-2", None, None)
        .unwrap();
    let codex = store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(codex.native_session_id, "native-2");
    assert_eq!(codex.rollout_path.as_deref(), Some("/rollout.jsonl"));
    store.set_thread_role(&thread.id, Some("planner")).unwrap();
    let found = store
        .find_thread_by_native_session(ProviderId::Codex, "native-2")
        .unwrap()
        .unwrap();
    assert_eq!(found.id, thread.id);
    assert_eq!(found.role.as_deref(), Some("planner"));
}

#[test]
fn store_clears_every_provider_session_for_one_provider() {
    let store = BatonStore::memory().unwrap();
    let new_thread = |title: &str| {
        store
            .create_thread(NewThread {
                title: title.into(),
                cwd: "/tmp/x".into(),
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

    assert_eq!(
        store
            .clear_provider_sessions_for_provider(ProviderId::Codex)
            .unwrap(),
        2,
        "every row for the signed-out provider is gone"
    );
    assert!(store
        .get_provider_session(&first.id, ProviderId::Codex)
        .unwrap()
        .is_none());
    assert!(store
        .get_provider_session(&second.id, ProviderId::Codex)
        .unwrap()
        .is_none());
    assert!(
        store
            .get_provider_session(&first.id, ProviderId::Claude)
            .unwrap()
            .is_some(),
        "other providers keep their sessions"
    );
    assert_eq!(
        store
            .clear_provider_sessions_for_provider(ProviderId::Codex)
            .unwrap(),
        0
    );
}

#[test]
fn store_move_thread_updates_cwd_and_clears_sessions() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "move".into(),
            cwd: "/tmp/old".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let other = store
        .create_thread(NewThread {
            title: "other".into(),
            cwd: "/tmp/other".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .upsert_provider_session(&thread.id, ProviderId::Codex, "codex-1", None, None)
        .unwrap();
    store
        .upsert_provider_session(&thread.id, ProviderId::Claude, "claude-1", None, None)
        .unwrap();
    store
        .upsert_provider_session(&other.id, ProviderId::Codex, "codex-other", None, None)
        .unwrap();

    let cleared = store.move_thread_cwd(&thread.id, "/tmp/new").unwrap();

    assert_eq!(cleared, 2, "both providers on the moved thread are cleared");
    assert_eq!(
        store.get_thread(&thread.id).unwrap().unwrap().cwd,
        "/tmp/new"
    );
    assert!(store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .is_none());
    assert!(store
        .get_provider_session(&thread.id, ProviderId::Claude)
        .unwrap()
        .is_none());
    assert!(
        store
            .get_provider_session(&other.id, ProviderId::Codex)
            .unwrap()
            .is_some(),
        "another thread keeps its session"
    );
    assert!(store.move_thread_cwd("missing", "/tmp/nope").is_err());
}

#[cfg(unix)]
#[test]
fn moving_a_thread_to_another_directory_moves_its_project_root() {
    let store = BatonStore::memory().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "move project".into(),
            cwd: first.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let before = thread.project_root.clone().expect("project root");

    store
        .move_thread_cwd(&thread.id, &second.path().to_string_lossy())
        .unwrap();

    let moved = store.get_thread(&thread.id).unwrap().unwrap();
    assert_eq!(moved.cwd, second.path().to_string_lossy());
    assert_eq!(
        moved.project_root.as_deref(),
        Some(second.path().to_string_lossy().as_ref())
    );
    assert_ne!(moved.project_root.as_deref(), Some(before.as_str()));
    let projects = baton::projects::list(&store, 10).unwrap();
    let roots: Vec<&str> = projects.iter().map(|row| row.root.as_str()).collect();
    assert!(
        roots.contains(&second.path().to_string_lossy().as_ref()),
        "{roots:?}"
    );
    assert!(
        !roots.contains(&first.path().to_string_lossy().as_ref()),
        "{roots:?}"
    );
}

#[test]
fn moving_a_thread_preserves_the_git_index() {
    let repo = tempfile::tempdir().unwrap();
    let new_dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    run(&["init", "-q"]);
    std::fs::write(repo.path().join("staged.txt"), "staged\n").unwrap();
    run(&["add", "staged.txt"]);
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "move index".into(),
            cwd: repo.path().to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();

    store
        .move_thread_cwd(&thread.id, &new_dir.path().to_string_lossy())
        .unwrap();

    let staged = run(&["diff", "--cached", "--name-only"]);
    assert!(staged.lines().any(|line| line == "staged.txt"), "{staged}");
}

#[test]
fn role_pin_refuses_a_thread_with_turns_at_the_write() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "role".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
        .unwrap();
    store
        .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .set_thread_session_mode(&thread.id, SessionMode::Orchestrate)
        .unwrap();
    let error = store
        .set_thread_role_pin(
            &thread.id,
            ProviderId::Claude,
            Some("claude-opus-5-5"),
            None,
            "orchestrator",
        )
        .unwrap_err();
    assert!(error.to_string().contains("no turns"), "{error}");
    let stored = store.get_thread(&thread.id).unwrap().unwrap();
    assert!(stored.role.is_none());
    assert_eq!(stored.current_provider, ProviderId::Codex);
    assert_eq!(
        stored.session_mode,
        SessionMode::Orchestrate,
        "no partial pin"
    );
}

#[test]
fn store_provider_sessions_record_and_clear_the_profile() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "profiles".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &thread.id,
            ProviderId::Codex,
            "native-work",
            Some("m".into()),
            None,
            Some("work"),
        )
        .unwrap();
    let codex = store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(codex.native_session_id, "native-work");
    assert_eq!(codex.profile.as_deref(), Some("work"));
    assert_eq!(
        store.list_provider_sessions(&thread.id).unwrap()[0]
            .profile
            .as_deref(),
        Some("work")
    );

    store
        .upsert_provider_session_with_profile(
            &thread.id,
            ProviderId::Codex,
            "native-default",
            None,
            None,
            None,
        )
        .unwrap();
    let codex = store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(codex.native_session_id, "native-default");
    assert_eq!(codex.profile, None, "a default write clears the profile");

    store
        .clear_provider_session(&thread.id, ProviderId::Codex)
        .unwrap();
    assert!(store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .is_none());
}

#[test]
fn store_pins_a_thread_profile_per_provider() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "thread profiles".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Codex)
            .unwrap(),
        None
    );
    store
        .set_thread_profile(&thread.id, ProviderId::Codex, "work")
        .unwrap();
    store
        .set_thread_profile(&thread.id, ProviderId::Claude, "personal")
        .unwrap();
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some("work")
    );
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Claude)
            .unwrap()
            .as_deref(),
        Some("personal"),
        "the pin is per provider"
    );
    store
        .set_thread_profile(&thread.id, ProviderId::Codex, "")
        .unwrap();
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some(""),
        "an empty pin means the provider entry"
    );

    let forked = store.fork_thread(&thread.id, "fork").unwrap();
    assert_eq!(
        store
            .get_thread_profile(&forked.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some(""),
        "a fork inherits the source pin"
    );
    assert_eq!(
        store
            .get_thread_profile(&forked.id, ProviderId::Claude)
            .unwrap()
            .as_deref(),
        Some("personal")
    );
}

#[test]
fn deleting_a_profile_clears_only_its_pins_and_sessions() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "work".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let other = store
        .create_thread(NewThread {
            title: "personal".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .set_thread_profile(&thread.id, ProviderId::Codex, "work")
        .unwrap();
    store
        .set_thread_profile(&other.id, ProviderId::Codex, "personal")
        .unwrap();
    store
        .set_thread_profile(&thread.id, ProviderId::Claude, "personal")
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &thread.id,
            ProviderId::Codex,
            "codex-work",
            None,
            None,
            Some("work"),
        )
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &other.id,
            ProviderId::Codex,
            "codex-personal",
            None,
            None,
            Some("personal"),
        )
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &thread.id,
            ProviderId::Claude,
            "claude-work",
            None,
            None,
            Some("work"),
        )
        .unwrap();

    let cleared = store
        .clear_profile_references(ProviderId::Codex, "work")
        .unwrap();
    assert_eq!(cleared, (1, 1));
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some(""),
        "the deleted profile pin moves to the provider entry"
    );
    assert_eq!(
        store
            .get_thread_profile(&other.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some("personal"),
        "another profile pin is untouched"
    );
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Claude)
            .unwrap()
            .as_deref(),
        Some("personal"),
        "another provider is untouched"
    );
    let detached = store
        .get_provider_session(&thread.id, ProviderId::Codex)
        .unwrap()
        .expect("the deleted profile's session row stays as a stale marker");
    assert_eq!(detached.profile.as_deref(), Some(""));
    assert!(store
        .get_provider_session(&other.id, ProviderId::Codex)
        .unwrap()
        .is_some());
    assert!(store
        .get_provider_session(&thread.id, ProviderId::Claude)
        .unwrap()
        .is_some());
    assert_eq!(
        store
            .clear_profile_references(ProviderId::Codex, "work")
            .unwrap(),
        (0, 0),
        "clearing an already deleted profile is idempotent"
    );
    assert!(
        store
            .clear_profile_references(ProviderId::Codex, "")
            .is_err(),
        "an empty profile never means every session"
    );
}

#[test]
fn a_detached_session_profile_follows_the_global_choice() {
    let store = BatonStore::memory().unwrap();
    let unpinned = store
        .create_thread(NewThread {
            title: "unpinned".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &unpinned.id,
            ProviderId::Codex,
            "codex-work",
            None,
            None,
            Some("work"),
        )
        .unwrap();
    store
        .clear_profile_references(ProviderId::Codex, "work")
        .unwrap();
    let session = store
        .get_provider_session(&unpinned.id, ProviderId::Codex)
        .unwrap()
        .expect("the detached session row stays as a stale marker");
    assert_eq!(session.profile.as_deref(), Some(""));
    assert_eq!(
        store
            .thread_effective_profile(&unpinned.id, ProviderId::Codex)
            .unwrap(),
        None,
        "a detached session marker is not a pin and falls through to the global choice"
    );

    let pinned = store
        .create_thread(NewThread {
            title: "pinned".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .set_thread_profile(&pinned.id, ProviderId::Codex, "")
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &pinned.id,
            ProviderId::Codex,
            "codex-entry",
            None,
            None,
            Some(""),
        )
        .unwrap();
    assert_eq!(
        store
            .thread_effective_profile(&pinned.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some(""),
        "an explicit provider-entry pin keeps its meaning"
    );
}

#[test]
fn renaming_a_profile_moves_only_its_pins_and_sessions() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "work".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let other = store
        .create_thread(NewThread {
            title: "personal".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .set_thread_profile(&thread.id, ProviderId::Codex, "work")
        .unwrap();
    store
        .set_thread_profile(&other.id, ProviderId::Codex, "personal")
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &thread.id,
            ProviderId::Codex,
            "codex-work",
            None,
            None,
            Some("work"),
        )
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            &other.id,
            ProviderId::Codex,
            "codex-personal",
            None,
            None,
            Some("personal"),
        )
        .unwrap();

    let moved = store
        .rename_profile_references(ProviderId::Codex, "work", "office")
        .unwrap();
    assert_eq!(moved, (1, 1));
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some("office")
    );
    assert_eq!(
        store
            .get_thread_profile(&other.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some("personal")
    );
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .profile
            .as_deref(),
        Some("office")
    );
    assert_eq!(
        store
            .get_provider_session(&other.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .profile
            .as_deref(),
        Some("personal")
    );

    store
        .set_thread_profile(&thread.id, ProviderId::Codex, "taken")
        .unwrap();
    let conflict = store
        .rename_profile_references(ProviderId::Codex, "office", "taken")
        .unwrap_err()
        .to_string();
    assert!(
        conflict.contains("already has thread references"),
        "{conflict}"
    );
    assert_eq!(
        store
            .get_thread_profile(&thread.id, ProviderId::Codex)
            .unwrap()
            .as_deref(),
        Some("taken")
    );
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .profile
            .as_deref(),
        Some("office"),
        "a refused rename leaves the session name unchanged"
    );
    assert!(store
        .rename_profile_references(ProviderId::Codex, "office", "office")
        .is_err());
    assert!(store
        .rename_profile_references(ProviderId::Codex, "", "next")
        .is_err());
}

#[test]
fn store_rewind_truncates_and_clears_sessions() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "t".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&thread.id, 1, "user", None, None, "one")
        .unwrap();
    store
        .add_message(&thread.id, 1, "assistant", None, None, "reply one")
        .unwrap();
    store
        .add_message(&thread.id, 2, "user", None, None, "two")
        .unwrap();
    store
        .add_message(&thread.id, 2, "assistant", None, None, "reply two")
        .unwrap();
    store
        .upsert_provider_session(&thread.id, ProviderId::Claude, "native-a", None, None)
        .unwrap();
    store
        .add_usage(
            &thread.id,
            1,
            ProviderId::Claude,
            None,
            &TurnUsage {
                input_tokens: 1,
                output_tokens: 1,
                cache_read_tokens: 1,
                cache_creation_tokens: 1,
                cost_usd: None,
            },
        )
        .unwrap();
    store
        .add_usage(
            &thread.id,
            2,
            ProviderId::Claude,
            None,
            &TurnUsage {
                input_tokens: 2,
                output_tokens: 2,
                cache_read_tokens: 2,
                cache_creation_tokens: 2,
                cost_usd: None,
            },
        )
        .unwrap();

    store
        .start_turn_record(&thread.id, 1, ProviderId::Claude, None)
        .unwrap();
    store
        .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .start_turn_record(&thread.id, 2, ProviderId::Claude, None)
        .unwrap();

    store.rewind_thread(&thread.id, 2).unwrap();
    let messages = store.list_messages(&thread.id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text, "one");
    assert!(store
        .get_provider_session(&thread.id, ProviderId::Claude)
        .unwrap()
        .is_none());
    assert_eq!(store.list_usage(Some(&thread.id)).unwrap().len(), 1);
    assert_eq!(store.next_turn_number(&thread.id).unwrap(), 2);
    assert_eq!(
        store.list_turn_records(&thread.id).unwrap().len(),
        1,
        "rewind removes turn records at or after the cutoff"
    );
}

#[test]
fn rewind_can_keep_a_provider_session_for_native_rollback() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "native rewind".into(),
            cwd: "/tmp/x".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("m".into()),
        })
        .unwrap();
    store
        .add_message(&thread.id, 1, "user", Some("codex"), Some("m"), "one")
        .unwrap();
    store
        .upsert_provider_session(
            &thread.id,
            ProviderId::Codex,
            "native-a",
            Some("m".into()),
            None,
        )
        .unwrap();
    store
        .rewind_thread_keeping_provider_sessions(&thread.id, 1)
        .unwrap();
    assert!(store.list_messages(&thread.id).unwrap().is_empty());
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .native_session_id,
        "native-a"
    );
}

#[test]
fn store_turn_records_and_reconcile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    let store = BatonStore::open(&path).unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "t".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("m".into()),
        })
        .unwrap();
    store
        .start_turn_record(&thread.id, 1, ProviderId::Codex, Some("m"))
        .unwrap();
    store
        .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .start_turn_record(&thread.id, 2, ProviderId::Codex, Some("m"))
        .unwrap();

    let running = store.get_turn_record(&thread.id, 2).unwrap().unwrap();
    assert_eq!(running.phase, TurnPhase::Running);
    assert!(running.ended_at.is_none());

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE turns SET owner_pid = 0, owner_start = NULL WHERE thread_id = ? AND turn = 2",
        rusqlite::params![thread.id],
    )
    .unwrap();

    let reconciled = store.reconcile_running_turns(Some("/tmp/project")).unwrap();
    assert_eq!(reconciled.len(), 1);
    assert_eq!(reconciled[0].turn, 2);

    let turns = store.list_turn_records(&thread.id).unwrap();
    assert_eq!(turns[0].phase, TurnPhase::Completed);
    assert_eq!(turns[1].phase, TurnPhase::Unverified);
    assert!(turns[1].ended_at.is_some());
    let phases = store
        .latest_turn_phases(std::slice::from_ref(&thread.id))
        .unwrap();
    assert_eq!(phases.get(&thread.id), Some(&TurnPhase::Unverified));
    assert_eq!(
        store
            .reconcile_running_turns(Some("/tmp/project"))
            .unwrap()
            .len(),
        0,
        "reconcile is idempotent"
    );
}

#[cfg(unix)]
#[test]
fn store_thread_lookup_accepts_symlinked_project_paths() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "linked".into(),
            cwd: real.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let linked = store
        .create_thread(NewThread {
            title: "stored through link".into(),
            cwd: link.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    for path in [&real, &link] {
        let found = store.list_threads_for_path(path).unwrap();
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|row| row.id == thread.id));
        assert!(found.iter().any(|row| row.id == linked.id));
    }
}

#[cfg(unix)]
#[test]
fn store_thread_lookup_canonicalizes_the_stored_path() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "stored through link".into(),
            cwd: link.to_string_lossy().to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let found = store.list_threads_for_path(&real).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, thread.id);
}

#[test]
fn store_search_is_project_scoped_and_matches_titles_or_text() {
    let store = BatonStore::memory().unwrap();
    let first = store
        .create_thread(NewThread {
            title: "authentication refactor".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let second = store
        .create_thread(NewThread {
            title: "other project".into(),
            cwd: "/tmp/two".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&first.id, 1, "user", None, None, "Fix the LOGIN redirect")
        .unwrap();
    store
        .add_message(
            &first.id,
            2,
            "assistant",
            None,
            None,
            "coverage is 100% now",
        )
        .unwrap();
    store
        .add_message(
            &second.id,
            1,
            "assistant",
            None,
            None,
            "login also appears here",
        )
        .unwrap();
    let scoped = store
        .search_messages(Some("/tmp/one"), "login", 20)
        .unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].thread_id, first.id);
    let by_title = store
        .search_messages(Some("/tmp/one"), "AUTHENTICATION", 20)
        .unwrap();
    assert_eq!(
        by_title.len(),
        2,
        "a title match returns each matching message"
    );
    assert!(by_title
        .iter()
        .all(|result| result.title == "authentication refactor"));
    let all = store.search_messages(None, "login", 20).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(store.search_messages(None, "", 20).unwrap().len(), 0);
    let literal_percent = store.search_messages(Some("/tmp/one"), "%", 20).unwrap();
    assert_eq!(literal_percent.len(), 1, "LIKE wildcards are escaped");
    assert!(literal_percent[0].text.contains("100%"));
}

#[test]
fn store_search_ranks_title_matches_above_newer_message_hits() {
    let store = BatonStore::memory().unwrap();
    let title_match = store
        .create_thread(NewThread {
            title: "login redesign".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let message_match = store
        .create_thread(NewThread {
            title: "unrelated thread".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&title_match.id, 1, "assistant", None, None, "nothing here")
        .unwrap();
    store
        .add_message(
            &message_match.id,
            1,
            "assistant",
            None,
            None,
            "login details are here",
        )
        .unwrap();

    let results = store.search_messages(None, "login", 20).unwrap();
    assert_eq!(results[0].thread_id, title_match.id);
    assert_eq!(results[0].title, "login redesign");
    assert_eq!(results[1].thread_id, message_match.id);
}

#[test]
fn store_search_orders_title_matches_by_thread_last_update() {
    let store = BatonStore::memory().unwrap();
    let older_title = store
        .create_thread(NewThread {
            title: "login redesign".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&older_title.id, 1, "assistant", None, None, "nothing here")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let newer_title_without_messages = store
        .create_thread(NewThread {
            title: "login errors".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let newest_title_with_message = store
        .create_thread(NewThread {
            title: "login retries".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(
            &newest_title_with_message.id,
            1,
            "assistant",
            None,
            None,
            "login retry",
        )
        .unwrap();

    let title_hits = store
        .search_messages(Some("/tmp/one"), "login", 20)
        .unwrap();
    let order: Vec<&str> = title_hits
        .iter()
        .map(|result| result.thread_id.as_str())
        .collect();
    assert_eq!(
        order,
        vec![
            newest_title_with_message.id.as_str(),
            newer_title_without_messages.id.as_str(),
            older_title.id.as_str()
        ],
        "title hits sort by the thread's last update, including title-only threads"
    );

    let message_only_older = store
        .create_thread(NewThread {
            title: "unrelated older".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(
            &message_only_older.id,
            1,
            "assistant",
            None,
            None,
            "login details older",
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let message_only_newer = store
        .create_thread(NewThread {
            title: "unrelated newer".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(
            &message_only_newer.id,
            1,
            "assistant",
            None,
            None,
            "login details newer",
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .rename_thread(&message_only_older.id, "unrelated older renamed")
        .unwrap();

    let all = store
        .search_messages(Some("/tmp/one"), "login", 20)
        .unwrap();
    let message_only: Vec<&str> = all
        .iter()
        .filter(|result| {
            result.title == "unrelated older renamed" || result.title == "unrelated newer"
        })
        .map(|result| result.thread_id.as_str())
        .collect();
    assert_eq!(
        message_only,
        vec![
            message_only_newer.id.as_str(),
            message_only_older.id.as_str()
        ],
        "message-only hits keep message-id order even after the older thread is touched"
    );
}

#[test]
fn store_search_returns_a_title_only_thread_without_messages() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "login redesign".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();

    for cwd in [Some("/tmp/one"), None] {
        let results = store.search_messages(cwd, "login", 20).unwrap();
        assert_eq!(results.len(), 1, "one title-only hit");
        assert_eq!(results[0].thread_id, thread.id);
        assert_eq!(results[0].message_id, 0);
        assert_eq!(results[0].role, "thread");
        assert_eq!(results[0].text, "");
        assert!(results[0].created_at.starts_with("20"));
    }
}

#[test]
fn store_search_folds_accents_case_and_unicode_scripts() {
    let store = BatonStore::memory().unwrap();
    let accented = store
        .create_thread(NewThread {
            title: "Café Planning".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let sharp = store
        .create_thread(NewThread {
            title: "Straße".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let thai = store
        .create_thread(NewThread {
            title: "Thai ทำ".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    let greek = store
        .create_thread(NewThread {
            title: "Greek ΟΔΟΣ".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&accented.id, 1, "assistant", None, None, "café résumé")
        .unwrap();
    store
        .add_message(
            &accented.id,
            2,
            "assistant",
            None,
            None,
            "re\u{0301}sume\u{0301} decomposed",
        )
        .unwrap();
    store
        .add_message(&sharp.id, 1, "assistant", None, None, "STRASSE detail")
        .unwrap();
    store
        .add_message(
            &thai.id,
            1,
            "assistant",
            None,
            None,
            "ท\u{0E4D}\u{0E32} note",
        )
        .unwrap();
    store
        .add_message(&greek.id, 1, "assistant", None, None, "οδος detail")
        .unwrap();
    let forms = store
        .create_thread(NewThread {
            title: "Unicode forms".into(),
            cwd: "/tmp/one".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&forms.id, 1, "assistant", None, None, "ㄱㅏ jamo")
        .unwrap();
    store
        .add_message(&forms.id, 2, "assistant", None, None, "ǣ macron")
        .unwrap();
    store
        .add_message(&forms.id, 3, "assistant", None, None, "ℤ zone")
        .unwrap();

    for (query, expected_thread) in [
        ("cafe", accented.id.as_str()),
        ("CAFÉ", accented.id.as_str()),
        ("straße", sharp.id.as_str()),
        ("STRASSE", sharp.id.as_str()),
        ("ทำ", thai.id.as_str()),
        ("ท\u{0E4D}\u{0E32}", thai.id.as_str()),
        ("οδοσ", greek.id.as_str()),
        ("ΟΔΟΣ", greek.id.as_str()),
        ("가", forms.id.as_str()),
        ("ae", forms.id.as_str()),
        ("z", forms.id.as_str()),
    ] {
        let results = store.search_messages(Some("/tmp/one"), query, 20).unwrap();
        assert!(
            results.iter().any(|row| row.thread_id == expected_thread),
            "query {query:?} should match {expected_thread}: {results:?}"
        );
    }

    let decomposed = store
        .search_messages(Some("/tmp/one"), "resume", 20)
        .unwrap();
    assert_eq!(
        decomposed.len(),
        2,
        "precomposed and decomposed spellings both match"
    );
    let title_hits = store.search_messages(None, "cafe", 20).unwrap();
    assert_eq!(title_hits.len(), 2, "a title hit returns each message");
    assert!(title_hits.iter().all(|row| row.title == "Café Planning"));
}

#[test]
fn store_search_fold_function_exists_on_file_client_and_read_only_stores() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("baton.sqlite");
    let thread_id = {
        let store = BatonStore::open(&path).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "Café".into(),
                cwd: "/tmp/one".into(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(&thread.id, 1, "assistant", None, None, "résumé détaillé")
            .unwrap();
        thread.id
    };
    for query in ["cafe", "resume"] {
        let open = BatonStore::open(&path).unwrap();
        let hits = open.search_messages(Some("/tmp/one"), query, 20).unwrap();
        assert_eq!(hits.len(), 1, "open store for {query}");
        assert_eq!(hits[0].thread_id, thread_id);

        let client = BatonStore::open_client(&path, None).unwrap();
        let hits = client.search_messages(Some("/tmp/one"), query, 20).unwrap();
        assert_eq!(hits.len(), 1, "client store for {query}");
        assert_eq!(hits[0].thread_id, thread_id);

        let read_only = BatonStore::open_read_only(&path).unwrap();
        let hits = read_only
            .search_messages(Some("/tmp/one"), query, 20)
            .unwrap();
        assert_eq!(hits.len(), 1, "read-only store for {query}");
        assert_eq!(hits[0].thread_id, thread_id);
    }
}

#[test]
fn store_review_notes_track_sent_state_and_rewind() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "review".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();

    let first = store
        .add_review_note(
            &thread.id,
            1,
            &NewReviewNote {
                path: "src/lib.rs",
                line: 2,
                added: true,
                body: "fix this",
                diff_fingerprint: "diff-a",
            },
        )
        .unwrap();
    store
        .add_review_note(
            &thread.id,
            2,
            &NewReviewNote {
                path: "src/main.rs",
                line: 7,
                added: false,
                body: "remove this",
                diff_fingerprint: "diff-b",
            },
        )
        .unwrap();
    assert_eq!(
        store
            .list_unsent_review_notes(&thread.id, 1, "diff-a")
            .unwrap()
            .len(),
        1,
        "unsent notes are restored for their exact diff"
    );
    assert!(
        store
            .list_unsent_review_notes(&thread.id, 1, "other-diff")
            .unwrap()
            .is_empty(),
        "a fingerprint mismatch must not attach stale notes"
    );

    store.mark_review_notes_sent(&thread.id, &[first]).unwrap();
    assert!(
        store
            .list_unsent_review_notes(&thread.id, 1, "diff-a")
            .unwrap()
            .is_empty(),
        "sent notes do not reappear on reopen"
    );

    let second = store
        .add_review_note(
            &thread.id,
            2,
            &NewReviewNote {
                path: "src/main.rs",
                line: 8,
                added: true,
                body: "delete me",
                diff_fingerprint: "diff-b",
            },
        )
        .unwrap();
    store.delete_review_notes(&thread.id, &[second]).unwrap();
    assert_eq!(
        store
            .list_unsent_review_notes(&thread.id, 2, "diff-b")
            .unwrap()
            .len(),
        1,
        "deleting one note leaves the other note on the same turn"
    );

    let turn_one = store
        .add_review_note(
            &thread.id,
            1,
            &NewReviewNote {
                path: "src/lib.rs",
                line: 3,
                added: true,
                body: "keep",
                diff_fingerprint: "diff-a",
            },
        )
        .unwrap();
    store
        .add_review_note(
            &thread.id,
            2,
            &NewReviewNote {
                path: "src/main.rs",
                line: 9,
                added: true,
                body: "drop",
                diff_fingerprint: "diff-b",
            },
        )
        .unwrap();
    store.rewind_thread(&thread.id, 2).unwrap();
    let remaining = store
        .list_unsent_review_notes(&thread.id, 1, "diff-a")
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, turn_one);
    assert!(
        store
            .list_unsent_review_notes(&thread.id, 2, "diff-b")
            .unwrap()
            .is_empty(),
        "rewind removes review notes at the cutoff"
    );
}

#[test]
fn store_queue_is_fifo_and_cleared_on_rewind() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "t".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store.enqueue_message(&thread.id, "first").unwrap();
    store.enqueue_message(&thread.id, "second").unwrap();
    assert_eq!(
        store.list_queued_messages(&thread.id).unwrap(),
        vec!["first", "second"]
    );
    assert_eq!(
        store.pop_queued_message(&thread.id).unwrap().as_deref(),
        Some("first")
    );
    assert_eq!(
        store.list_queued_messages(&thread.id).unwrap(),
        vec!["second"]
    );

    store.rewind_thread(&thread.id, 1).unwrap();
    assert!(store.list_queued_messages(&thread.id).unwrap().is_empty());
}

#[test]
fn store_thread_mode_and_goal_persist() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "t".into(),
            cwd: "/tmp/project".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    assert_eq!(thread.permission_mode, PermissionMode::Default);
    assert_eq!(thread.goal, None);
    assert!(!thread.goal_paused);

    store
        .set_thread_permission_mode(&thread.id, PermissionMode::Plan)
        .unwrap();
    store
        .set_thread_goal(&thread.id, Some("ship the fix"), true)
        .unwrap();
    let updated = store.get_thread(&thread.id).unwrap().unwrap();
    assert_eq!(updated.permission_mode, PermissionMode::Plan);
    assert_eq!(updated.goal.as_deref(), Some("ship the fix"));
    assert!(updated.goal_paused);
}

#[test]
fn store_migration_resets_stale_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    {
        let legacy = rusqlite::Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                r#"
                CREATE TABLE threads (
                  id TEXT PRIMARY KEY,
                  title TEXT NOT NULL,
                  cwd TEXT NOT NULL,
                  current_provider TEXT NOT NULL,
                  current_model TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
                );
                "#,
            )
            .unwrap();
        legacy
            .execute(
                "INSERT INTO threads VALUES ('stale-id', 'stale', '/x', 'codex', 'gpt-6.1-sol', '2026-01-01', '2026-01-01')",
                [],
            )
            .unwrap();
        legacy
            .execute(
                "INSERT INTO threads VALUES ('fresh-id', 'fresh', '/x', 'claude', 'claude-opus-5-5', '2026-01-01', '2026-01-01')",
                [],
            )
            .unwrap();
    }
    let store = BatonStore::open(&path).unwrap();
    let stale = store.get_thread("stale-id").unwrap().unwrap();
    assert_eq!(stale.current_model, None);
    assert_eq!(stale.permission_mode, PermissionMode::Default);
    assert_eq!(stale.goal, None);
    assert!(!stale.goal_paused);
    assert!(!stale.pinned);
    assert_eq!(
        store
            .get_thread("fresh-id")
            .unwrap()
            .unwrap()
            .current_model
            .as_deref(),
        Some("claude-opus-5-5")
    );
}

#[test]
fn store_import_thread() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .import_thread(
            NewThread {
                title: "imported".into(),
                cwd: "/tmp/repo".into(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: Some("claude-opus-5-5".into()),
            },
            "native-import",
            None,
            &[
                ImportedMessage {
                    role: "user",
                    text: "fix the bug".into(),
                    created_at: "2026-01-01".into(),
                },
                ImportedMessage {
                    role: "assistant",
                    text: "done".into(),
                    created_at: "2026-01-01".into(),
                },
                ImportedMessage {
                    role: "user",
                    text: "thanks".into(),
                    created_at: "2026-01-01".into(),
                },
            ],
        )
        .unwrap();
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Claude)
            .unwrap()
            .unwrap()
            .native_session_id,
        "native-import"
    );
    assert_eq!(store.list_messages(&thread.id).unwrap().len(), 3);
    assert_eq!(store.next_turn_number(&thread.id).unwrap(), 3);
    assert_eq!(store.latest_fork_turn(&thread.id).unwrap(), 1);
    let (forked, cutoff) = store
        .fork_thread_from_last_reply(&thread.id, "imported fork")
        .unwrap();
    assert_eq!(cutoff, 1);
    assert_eq!(
        store
            .list_messages(&forked.id)
            .unwrap()
            .iter()
            .map(|message| (message.turn, message.role.as_str(), message.text.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "user", "fix the bug"), (1, "assistant", "done"),]
    );
    assert!(store.list_turn_records(&forked.id).unwrap().is_empty());
    assert_eq!(store.next_turn_number(&forked.id).unwrap(), 2);
}

#[test]
fn handoff_builds_sections_and_respects_budget() {
    let handoff = build_handoff(
        "/work/repo",
        "fix login",
        &[
            message("user", "fix the login bug"),
            message("assistant", "done, tests pass"),
        ],
        Some("M src/auth.ts"),
        None,
    );
    assert!(handoff.contains("[baton context handoff]"));
    assert!(handoff.contains("Working directory: /work/repo"));
    assert!(handoff.contains("[user]\nfix the login bug"));
    assert!(handoff.contains("[assistant (claude/m)]\ndone, tests pass"));
    assert!(handoff.contains("M src/auth.ts"));
    assert!(handoff.contains("[end handoff]"));

    let long_messages: Vec<HandoffMessage> = (0..30)
        .map(|index| {
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            message(role, &format!("message number {index} {}", "x".repeat(200)))
        })
        .collect();
    let capped = build_handoff("/r", "t", &long_messages, None, Some(2000));
    assert!(capped.contains("earlier messages omitted]"));
    assert!(!capped.contains("message number 0 "));
    assert!(capped.contains("message number 29 "));

    let wrapped = wrap_prompt_with_handoff("HANDOFF", "do the thing");
    assert!(wrapped.starts_with("HANDOFF"));
    assert!(wrapped.ends_with("do the thing"));
}

#[test]
fn an_unknown_provider_session_key_round_trips_without_becoming_claude() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "custom".into(),
            cwd: "/tmp/custom".into(),
            provider_key: None,
            current_provider: ProviderId::Claude,
            current_model: None,
        })
        .unwrap();
    let key = baton::types::ProviderKey::from_stored("custom-agent");
    store
        .upsert_provider_session(&thread.id, key.clone(), "native-1", None, None)
        .unwrap();
    let sessions = store.list_provider_sessions(&thread.id).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].provider.as_str(), "custom-agent");
    assert_eq!(
        sessions[0].provider.builtin(),
        None,
        "an unknown stored provider must not be coerced to a built-in"
    );
    assert!(store
        .get_provider_session(&thread.id, key)
        .unwrap()
        .is_some());
    assert!(
        store
            .get_provider_session(&thread.id, ProviderId::Claude)
            .unwrap()
            .is_none(),
        "the built-in name must not match a different stored key"
    );
}

#[test]
fn provider_session_covered_turn_defaults_to_zero_and_only_moves_forward() {
    let store = BatonStore::memory().unwrap();
    let thread = store
        .create_thread(NewThread {
            title: "covered".into(),
            cwd: "/tmp/covered".into(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: Some("m".into()),
        })
        .unwrap();
    store
        .upsert_provider_session(&thread.id, ProviderId::Codex, "s1", Some("m".into()), None)
        .unwrap();
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .covered_turn,
        0,
        "a brand new session has seen nothing"
    );
    store
        .mark_provider_session_covered(&thread.id, ProviderId::Codex, 3)
        .unwrap();
    store
        .mark_provider_session_covered(&thread.id, ProviderId::Codex, 2)
        .unwrap();
    assert_eq!(
        store
            .get_provider_session(&thread.id, ProviderId::Codex)
            .unwrap()
            .unwrap()
            .covered_turn,
        3,
        "the marker never regresses"
    );
}

#[test]
fn handoff_prompt_includes_the_user_prompt_once() {
    let prompt = handoff_prompt(
        "/work/repo",
        "fix login",
        &[
            message("user", "fix the login bug"),
            message("assistant", "done, tests pass"),
        ],
        Some("M src/auth.rs"),
        "now add a test",
        None,
    );
    assert_eq!(prompt.matches("now add a test").count(), 1);
    assert!(prompt.contains("[user]\nfix the login bug"));
}

#[cfg(unix)]
fn seed_handoff_thread() -> (tempfile::TempDir, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.json"),
        r#"{"codex":{"api_key":"sk-live-abcdef123456"}}"#,
    )
    .unwrap();
    let bin = tempfile::tempdir().unwrap();
    let fake_codex = bin.path().join("codex");
    std::fs::write(&fake_codex, "#!/bin/sh\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    store
        .create_thread_with_id(
            NewThread {
                title: "handoff".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            },
            "handoff-thread".to_string(),
        )
        .unwrap();
    store
        .add_message(
            "handoff-thread",
            1,
            "user",
            Some("claude"),
            None,
            "older secret sk-live-abcdef123456",
        )
        .unwrap();
    store
        .add_message(
            "handoff-thread",
            2,
            "assistant",
            Some("claude"),
            None,
            "newer secret sk-live-abcdef123456",
        )
        .unwrap();
    store
        .upsert_provider_session_with_profile(
            "handoff-thread",
            ProviderId::Codex,
            "native",
            None,
            None,
            None,
        )
        .unwrap();
    store
        .mark_provider_session_covered("handoff-thread", ProviderId::Codex, 1)
        .unwrap();
    drop(store);
    (home, bin)
}

#[cfg(unix)]
#[test]
fn exec_preview_handoff_prints_the_redacted_payload_without_running_a_turn() {
    let (home, bin) = seed_handoff_thread();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .env("BATON_HOME", home.path())
        .env("PATH", path)
        .env("BATON_CLIPBOARD_COMMAND", "cat")
        .args([
            "-C",
            home.path().to_str().unwrap(),
            "exec",
            "-t",
            "handoff-thread",
            "-p",
            "codex",
            "--preview-handoff",
            "HANDOFF_PROMPT_TOKEN",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("[baton context handoff]"), "{stdout}");
    assert!(stdout.contains("newer secret"), "{stdout}");
    assert!(!stdout.contains("older secret"), "{stdout}");
    assert!(!stdout.contains("sk-live-abcdef123456"), "{stdout}");
    assert_eq!(
        stdout.matches("HANDOFF_PROMPT_TOKEN").count(),
        1,
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("1 unseen turn(s) for codex"), "{stderr}");
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert_eq!(store.list_messages("handoff-thread").unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn exec_handoff_prompt_cancels_without_starting_a_turn() {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    let (home, bin) = seed_handoff_thread();
    let pty = native_pty_system();
    let pair = pty
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_baton"));
    cmd.cwd(home.path());
    cmd.env("BATON_HOME", home.path());
    cmd.env(
        "PATH",
        format!(
            "{}:{}",
            bin.path().display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    cmd.env("BATON_CLIPBOARD_COMMAND", "cat");
    cmd.args([
        "-C",
        home.path().to_str().unwrap(),
        "exec",
        "-t",
        "handoff-thread",
        "-p",
        "codex",
        "HANDOFF_PROMPT_TOKEN",
    ]);
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let output = Arc::new(Mutex::new(Vec::new()));
    let output_clone = output.clone();
    let reader_thread = std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => output_clone
                    .lock()
                    .unwrap()
                    .extend_from_slice(&buffer[..read]),
            }
        }
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if String::from_utf8_lossy(&output.lock().unwrap()).contains("send this handoff?") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let prompt = String::from_utf8_lossy(&output.lock().unwrap()).to_string();
    assert!(prompt.contains("send this handoff?"), "{prompt}");
    writer.write_all(b"c\n").unwrap();
    writer.flush().unwrap();
    let status = child.wait().unwrap();
    reader_thread.join().unwrap();
    assert!(status.success());
    let text = String::from_utf8_lossy(&output.lock().unwrap()).to_string();
    assert!(
        text.contains("handoff cancelled; no turn was sent"),
        "{text}"
    );
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    assert_eq!(store.list_messages("handoff-thread").unwrap().len(), 2);
}

#[test]
fn handoff_truncation_keeps_utf8_intact() {
    let inside = format!("{}é{}", "a".repeat(3998), "z".repeat(10));
    let inside_handoff = build_handoff("/r", "t", &[message("user", &inside)], None, Some(20000));
    assert!(
        inside_handoff.contains("é"),
        "a character ending exactly at the limit must survive"
    );
    assert!(inside_handoff.contains("[...truncated]"));

    let straddling = format!("{}é{}", "a".repeat(3999), "z".repeat(10));
    let straddling_handoff = build_handoff(
        "/r",
        "t",
        &[message("user", &straddling)],
        None,
        Some(20000),
    );
    assert!(straddling_handoff.contains("[...truncated]"));
    assert!(
        straddling_handoff.contains(&"a".repeat(3999)),
        "truncation must back off to a character boundary"
    );
}

#[test]
fn usage_math_and_formatting() {
    let rate = cache_hit_rate(&TurnUsage {
        input_tokens: 100,
        cache_read_tokens: 900,
        cache_creation_tokens: 0,
        ..Default::default()
    });
    assert!((rate.unwrap() - 0.9).abs() < 1e-9);
    assert!(cache_hit_rate(&TurnUsage::default()).is_none());

    assert_eq!(format_token_count(999), "999");
    assert_eq!(format_token_count(1500), "1.5k");
    assert_eq!(format_token_count(2_500_000), "2.5M");

    let rows = vec![baton::store::UsageRow {
        thread_id: "t".into(),
        turn: 1,
        provider: ProviderId::Claude,
        model: None,
        usage: TurnUsage {
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: 900,
            cache_creation_tokens: 0,
            cost_usd: Some(0.05),
        },
        cost_source: None,
        created_at: String::new(),
    }];
    let totals = sum_usage(&rows);
    let line = format_usage_line(&totals);
    assert!(line.contains("1.0k"));
    assert!(line.contains("cache 90%"));
    assert!(line.contains("$0.05"));
}

#[test]
fn scanner_parses_claude_transcripts() {
    let contents = [
        r#"{"type":"user","sessionId":"session-123","cwd":"/work/project","timestamp":"2026-10-11T10:00:00.000Z","message":{"role":"user","content":"fix the login bug"}}"#,
        r#"{"type":"assistant","sessionId":"session-123","timestamp":"2026-10-11T10:00:05.000Z","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"fixed it"},{"type":"tool_use","id":"t1","name":"Bash"}]}}"#,
        r#"{"type":"user","isSidechain":true,"message":{"role":"user","content":"subagent chatter"}}"#,
        r#"{"type":"assistant","message":{"model":"<synthetic>","content":"local error"}}"#,
    ]
    .join("\n");
    let path = Path::new("/x/session-123.jsonl");
    let session = parse_claude_transcript(&contents, path, 1000, "session-123").unwrap();
    assert_eq!(session.native_session_id, "session-123");
    assert_eq!(session.cwd.as_deref(), Some("/work/project"));
    assert_eq!(session.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(session.messages.len(), 3);
    assert_eq!(session.messages[0].text, "fix the login bug");
}

#[test]
fn scanner_parses_codex_transcripts_with_dedupe() {
    let contents = [
        r#"{"type":"session_meta","payload":{"id":"native-thread-1","cwd":"/work/repo"}}"#,
        r#"{"type":"turn_context","payload":{"model":"gpt-5.6-luna","cwd":"/work/repo"}}"#,
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"add the endpoint"},"timestamp":"2026-10-11T10:59:00.000Z"}"#,
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"add the endpoint"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-9"}},"timestamp":"2026-10-11T10:59:00.000Z"}"#,
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"endpoint added"}]},"timestamp":"2026-10-11T11:00:00.000Z"}"#,
    ]
    .join("\n");
    let path = Path::new("/home/.codex/sessions/rollout-x.jsonl");
    let session = parse_codex_transcript(&contents, path, 1000).unwrap();
    assert_eq!(session.native_session_id, "native-thread-1");
    assert_eq!(session.model.as_deref(), Some("gpt-5.6-luna"));
    assert_eq!(session.cwd.as_deref(), Some("/work/repo"));
    assert_eq!(session.messages.len(), 2);
    assert_eq!(session.messages[0].text, "add the endpoint");
    assert_eq!(session.messages[1].text, "endpoint added");
}

#[test]
fn scanner_file_discovery() {
    let root = tempfile::tempdir().unwrap();
    let claude_project = root.path().join("projects").join("-work-repo");
    std::fs::create_dir_all(&claude_project).unwrap();
    let transcript = [
        r#"{"type":"user","sessionId":"sess-1","cwd":"/work/repo","message":{"role":"user","content":"hi there"}}"#,
        r#"{"type":"assistant","message":{"model":"claude-opus-5-5","content":"hello!"}}"#,
    ]
    .join("\n");
    let mut file = std::fs::File::create(claude_project.join("sess-1.jsonl")).unwrap();
    file.write_all(transcript.as_bytes()).unwrap();

    let sessions = baton::scanner::scan_claude_sessions(&root.path().join("projects"), 10);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].native_session_id, "sess-1");
    assert_eq!(sessions[0].messages.len(), 2);
}

#[test]
fn viewport_windowing() {
    use baton::tui::viewport::{window_messages, wrapped_rows, ViewportItem};
    assert_eq!(wrapped_rows("hello", 80), 1);
    assert_eq!(wrapped_rows(&"x".repeat(79), 80), 2);
    assert_eq!(wrapped_rows("a\nb\nc", 80), 3);

    let items: Vec<ViewportItem> = (1..=4)
        .map(|id| ViewportItem {
            id,
            role: "assistant".into(),
            text: format!("message {id}"),
            has_label: true,
            has_usage: false,
        })
        .collect();
    // Each message is 3 rows (margin + label + text) = 12 total rows
    // Budget 6 rows, offset 0 (bottom): shows m3, m4
    let windowed = window_messages(&items, 6, 80, 0);
    assert_eq!(windowed.visible.len(), 2);
    assert_eq!(windowed.visible[1].id, 4);
    assert_eq!(windowed.hidden_above, 2);
    assert_eq!(windowed.hidden_below, 0);

    // Offset 6 lines from bottom = top 6 rows: shows m1, m2
    let scrolled = window_messages(&items, 6, 80, 6);
    assert_eq!(scrolled.visible[0].id, 1);
    assert_eq!(scrolled.visible.last().unwrap().id, 2);
    assert_eq!(scrolled.hidden_below, 2);

    // Offset 3 lines from bottom: viewport covers rows 3-8, showing m2, m3
    let partial = window_messages(&items, 6, 80, 3);
    assert!(partial.visible.len() >= 2);
    assert_eq!(partial.visible.first().unwrap().id, 2);
    assert_eq!(partial.visible.last().unwrap().id, 3);
}

#[test]
fn prompt_history_is_project_scoped_capped_and_deduped() {
    let store = BatonStore::memory().unwrap();
    store.record_prompt("/proj-a", "first").unwrap();
    store.record_prompt("/proj-a", "first").unwrap(); // consecutive repeat skipped
    store.record_prompt("/proj-b", "other project").unwrap();
    store.record_prompt("/proj-a", "second").unwrap();
    assert_eq!(
        store.list_prompt_history("/proj-a").unwrap(),
        vec!["first", "second"]
    );
    assert_eq!(
        store.list_prompt_history("/proj-b").unwrap(),
        vec!["other project"]
    );
    assert!(store.list_prompt_history("/proj-c").unwrap().is_empty());

    for index in 0..150 {
        store
            .record_prompt("/proj-a", &format!("prompt {index}"))
            .unwrap();
    }
    let history = store.list_prompt_history("/proj-a").unwrap();
    assert_eq!(history.len(), 100, "history caps at 100 entries");
    assert_eq!(
        history.first().unwrap(),
        "prompt 50",
        "oldest entries fall off"
    );
    assert_eq!(history.last().unwrap(), "prompt 149");
}

#[test]
fn memories_are_scoped_deduped_and_removable() {
    let store = BatonStore::memory().unwrap();
    let project = store.add_memory("project", "/proj-a", "Use tabs").unwrap();
    assert_eq!(
        store.add_memory("project", "/proj-a", "Use tabs").unwrap(),
        project,
        "an identical project memory is returned as-is"
    );
    let global = store
        .add_memory("global", "/proj-a", "Answer briefly")
        .unwrap();
    let other = store
        .add_memory("project", "/proj-b", "Other project")
        .unwrap();

    let a = store.list_memories("/proj-a").unwrap();
    assert_eq!(
        a.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
        vec!["Use tabs", "Answer briefly"]
    );
    assert_eq!(a[0].scope, "project");
    let b = store.list_memories("/proj-b").unwrap();
    assert_eq!(
        b.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
        vec!["Other project", "Answer briefly"]
    );

    assert!(
        !store.remove_memory("/proj-a", other).unwrap(),
        "another project's memory is protected"
    );
    assert!(store.remove_memory("/proj-a", project).unwrap());
    assert_eq!(store.list_memories("/proj-a").unwrap().len(), 1);
    assert!(store.remove_memory("/proj-a", global).unwrap());
    assert!(store.list_memories("/proj-a").unwrap().is_empty());

    assert!(store
        .add_memory("project", "/proj-a", &"x".repeat(2001))
        .is_err());
    assert!(store.add_memory("nonsense", "/proj-a", "x").is_err());
}

#[test]
fn memory_writes_and_their_audit_events_commit_together() {
    let store = BatonStore::memory().unwrap();
    let add = baton::audit::event(
        baton::audit::LOCAL_CLI_ACTOR,
        "installation",
        None,
        None,
        baton::audit::AuditAction::MemoryAdd,
        &serde_json::json!({"text_len": 8}),
    )
    .unwrap();
    let mut invalid = add.clone();
    invalid.payload_digest = "short".into();
    assert!(store
        .add_memory_with_audit("project", "/proj-a", "Use tabs", &invalid)
        .is_err());
    assert!(store.list_memories("/proj-a").unwrap().is_empty());
    assert!(store.list_audit_events(10).unwrap().is_empty());

    let (id, wrote) = store
        .add_memory_with_audit("project", "/proj-a", "Use tabs", &add)
        .unwrap();
    assert_eq!(wrote.action, "memory.add");
    assert_eq!(wrote.target.as_deref(), Some(id.to_string().as_str()));
    assert_eq!(store.list_memories("/proj-a").unwrap().len(), 1);

    let remove = baton::audit::event(
        baton::audit::LOCAL_CLI_ACTOR,
        "installation",
        None,
        None,
        baton::audit::AuditAction::MemoryRemove,
        &serde_json::json!({"id": id}),
    )
    .unwrap();
    let removed = store
        .remove_memory_with_audit("/proj-a", id, &remove)
        .unwrap()
        .expect("a present memory writes its row");
    assert_eq!(removed.target.as_deref(), Some(id.to_string().as_str()));
    assert!(store.list_memories("/proj-a").unwrap().is_empty());
    assert!(store
        .remove_memory_with_audit("/proj-a", id, &remove)
        .unwrap()
        .is_none());

    store.add_memory("project", "/proj-a", "Keep").unwrap();
    let clear = baton::audit::event(
        baton::audit::LOCAL_CLI_ACTOR,
        "installation",
        Some("/proj-a"),
        None,
        baton::audit::AuditAction::MemoryClear,
        &serde_json::json!({"global": false}),
    )
    .unwrap();
    let (cleared, wrote) = store
        .clear_memories_with_audit("/proj-a", false, &clear)
        .unwrap();
    assert_eq!(cleared, 1);
    assert_eq!(wrote.target.as_deref(), Some("/proj-a"));
    let events = store.list_audit_events(10).unwrap();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0].action, "memory.clear");
    assert_eq!(events[1].action, "memory.remove");
    assert_eq!(events[2].action, "memory.add");
}

#[test]
fn abandoned_orchestration_is_reconciled_without_losing_completed_tasks() {
    let store = BatonStore::memory().unwrap();
    store
        .create_orchestration_run_owned(
            &NewOrchestrationRun::new(
                "run-abandoned",
                "finish the work",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            ),
            Some(0),
            None,
        )
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-done",
            run_id: "run-abandoned",
            position: 1,
            title: "completed worker",
            provider: &ProviderId::Codex.into(),
            model: "model",
            prompt: "done",
            worktree_path: Some("/tmp/done"),
            branch: Some("baton/run/done"),
            commit_sha: Some("abc123"),
            thread_id: Some("thread-done"),
            status: "completed",
            text: Some("finished"),
            error: None,
            created_at: "now",
            finished_at: Some("now"),
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-running",
            run_id: "run-abandoned",
            position: 2,
            title: "running worker",
            provider: &ProviderId::Codex.into(),
            model: "model",
            prompt: "running",
            worktree_path: Some("/tmp/running"),
            branch: Some("baton/run/running"),
            commit_sha: None,
            thread_id: Some("thread-running"),
            status: "running",
            text: None,
            error: None,
            created_at: "now",
            finished_at: None,
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-waiting",
            run_id: "run-abandoned",
            position: 3,
            title: "waiting worker",
            provider: &ProviderId::Codex.into(),
            model: "model",
            prompt: "waiting",
            worktree_path: Some("/tmp/waiting"),
            branch: Some("baton/run/waiting"),
            commit_sha: Some("def456"),
            thread_id: Some("thread-waiting"),
            status: "needs_input",
            text: Some("BATON_QUESTION: choose a path"),
            error: None,
            created_at: "now",
            finished_at: Some("now"),
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .start_turn_record("thread-done", 1, ProviderId::Codex, Some("model"))
        .unwrap();
    store
        .finish_turn_record("thread-done", 1, TurnPhase::Completed, None)
        .unwrap();
    store
        .start_turn_record("thread-running", 1, ProviderId::Codex, Some("model"))
        .unwrap();

    let reconciled = baton::orchestrate::reconcile_abandoned_runs(&store).unwrap();
    assert_eq!(reconciled.len(), 1);
    assert_eq!(reconciled[0].run_id, "run-abandoned");
    assert_eq!(reconciled[0].status, "needs_input");
    assert_eq!(reconciled[0].completed_tasks, 1);
    assert_eq!(reconciled[0].failed_tasks, 1);
    assert_eq!(reconciled[0].needs_input_tasks, 1);

    let run = &store.list_orchestration_runs(10).unwrap()[0];
    assert_eq!(run.status, "needs_input");
    assert!(run.finished_at.is_some());
    let tasks = store.list_orchestration_tasks("run-abandoned").unwrap();
    assert_eq!(tasks[0].status, "completed");
    assert_eq!(tasks[0].commit_sha.as_deref(), Some("abc123"));
    assert_eq!(tasks[1].status, "failed");
    assert_eq!(tasks[2].status, "needs_input");
    assert_eq!(tasks[2].commit_sha.as_deref(), Some("def456"));
    assert!(
        tasks[1]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("exited before the run finished"),
        "task error: {:?}",
        tasks[1].error
    );
    assert_eq!(
        store
            .get_turn_record("thread-done", 1)
            .unwrap()
            .unwrap()
            .phase,
        TurnPhase::Completed
    );
    assert_eq!(
        store
            .get_turn_record("thread-running", 1)
            .unwrap()
            .unwrap()
            .phase,
        TurnPhase::Unverified
    );
}

#[test]
fn live_orchestration_owner_is_not_reconciled() {
    let store = BatonStore::memory().unwrap();
    let owner_pid = std::process::id();
    let owner_start = baton::process::process_start(owner_pid);
    store
        .create_orchestration_run_owned(
            &NewOrchestrationRun::new(
                "run-live",
                "keep working",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            ),
            Some(owner_pid),
            owner_start.as_deref(),
        )
        .unwrap();
    assert!(baton::orchestrate::reconcile_abandoned_runs(&store)
        .unwrap()
        .is_empty());
    assert_eq!(
        store.list_orchestration_runs(10).unwrap()[0].status,
        "running"
    );

    store
        .create_orchestration_run_owned(
            &NewOrchestrationRun::new(
                "run-reused-pid",
                "reused pid",
                ProviderId::Codex,
                "model",
                None,
                "{}",
                false,
            ),
            Some(owner_pid),
            Some("different process start"),
        )
        .unwrap();
    let reconciled = baton::orchestrate::reconcile_abandoned_runs(&store).unwrap();
    assert_eq!(reconciled.len(), 1);
    assert_eq!(reconciled[0].run_id, "run-reused-pid");

    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-legacy",
            "ownerless legacy row",
            ProviderId::Codex,
            "model",
            None,
            "{}",
            false,
        ))
        .unwrap();
    assert!(
        baton::orchestrate::reconcile_abandoned_runs(&store)
            .unwrap()
            .is_empty(),
        "an ownerless run cannot be proven abandoned"
    );
}

#[test]
fn secret_check_reports_sources_without_printing_values() {
    let home = tempfile::tempdir().unwrap();
    let claude = home.path().join("claude");
    let codex = home.path().join("codex");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(
        home.path().join("config.json"),
        r#"{"codex":{"mode":"api","api_key":"super-secret-value","api_key_env":"BATON_TEST_SECRET_CLI_KEY"}}"#,
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["secret", "check", "--json"])
        .env("BATON_HOME", home.path())
        .env("CLAUDE_CONFIG_DIR", &claude)
        .env("CODEX_HOME", &codex)
        .env_remove("BATON_TEST_SECRET_CLI_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !stdout.contains("super-secret-value"),
        "the report must never print the key: {stdout}"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    let providers = value["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 6);
    let codex = providers
        .iter()
        .find(|provider| provider["provider"] == "codex")
        .expect("codex row");
    assert_eq!(codex["mode"], "api");
    assert_eq!(codex["key_source"], "config-file");
    assert_eq!(codex["key_present"], true);
    assert_eq!(codex["key_variable"], "BATON_TEST_SECRET_CLI_KEY");
}

#[cfg(unix)]
#[test]
fn secret_check_reports_a_keychain_source_without_printing_the_value() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let claude = home.path().join("claude");
    let codex = home.path().join("codex");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(
        home.path().join("config.json"),
        r#"{"codex":{"mode":"api","apiKeyKeychain":"cli-keychain-test","apiKeyEnv":"BATON_TEST_ABSENT_CLI_KEYCHAIN_KEY"}}"#,
    )
    .unwrap();
    let security = home.path().join("security");
    std::fs::write(
        &security,
        "#!/bin/sh\nif [ \"$1\" = \"find-generic-password\" ]; then printf '%s' 'keychain-secret-value'; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&security, std::fs::Permissions::from_mode(0o755)).unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["secret", "check", "--json"])
        .env("BATON_HOME", home.path())
        .env("CLAUDE_CONFIG_DIR", &claude)
        .env("CODEX_HOME", &codex)
        .env("BATON_KEYCHAIN_COMMAND", &security)
        .env("BATON_KEYCHAIN_KIND", "security")
        .env_remove("BATON_TEST_ABSENT_CLI_KEYCHAIN_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !stdout.contains("keychain-secret-value"),
        "the report must never print the key: {stdout}"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let codex = value["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["provider"] == "codex")
        .expect("codex row");
    assert_eq!(codex["key_source"], "keychain");
    assert_eq!(codex["key_present"], true);
}

struct UsageRowSpec<'a> {
    turn: i64,
    provider: ProviderId,
    model: Option<&'a str>,
    created_at: &'a str,
    input: i64,
    output: i64,
    cache_read: i64,
    cost: Option<f64>,
}

fn usage_row(thread_id: &str, spec: UsageRowSpec<'_>) -> baton::store::UsageRow {
    baton::store::UsageRow {
        thread_id: thread_id.to_string(),
        turn: spec.turn,
        provider: spec.provider,
        model: spec.model.map(str::to_string),
        usage: TurnUsage {
            input_tokens: spec.input,
            output_tokens: spec.output,
            cache_read_tokens: spec.cache_read,
            cache_creation_tokens: 0,
            cost_usd: spec.cost,
        },
        cost_source: None,
        created_at: spec.created_at.to_string(),
    }
}

#[test]
fn group_usage_sums_days_models_and_providers() {
    let rows = vec![
        usage_row(
            "t1",
            UsageRowSpec {
                turn: 1,
                provider: ProviderId::Codex,
                model: Some("gpt-6.1-sol"),
                created_at: "2026-11-24T10:00:00Z",
                input: 10,
                output: 2,
                cache_read: 5,
                cost: Some(0.01),
            },
        ),
        usage_row(
            "t1",
            UsageRowSpec {
                turn: 2,
                provider: ProviderId::Codex,
                model: Some("gpt-6.1-sol"),
                created_at: "2026-11-25T10:00:00Z",
                input: 20,
                output: 4,
                cache_read: 10,
                cost: Some(0.02),
            },
        ),
        usage_row(
            "t2",
            UsageRowSpec {
                turn: 1,
                provider: ProviderId::Claude,
                model: None,
                created_at: "2026-11-25T11:00:00Z",
                input: 30,
                output: 6,
                cache_read: 15,
                cost: None,
            },
        ),
    ];

    let days = baton::usage::group_usage(&rows, baton::usage::UsageGroup::Day);
    assert_eq!(days.len(), 2);
    assert_eq!(days[0].0, "2026-11-25", "days are newest first");
    assert_eq!(days[0].1.turns, 2);
    assert_eq!(days[0].1.input_tokens, 50);
    assert_eq!(days[0].1.cache_read_tokens, 25);
    assert_eq!(days[0].1.cost_usd, Some(0.02));
    assert_eq!(days[1].0, "2026-11-24");
    assert_eq!(days[1].1.turns, 1);

    let models = baton::usage::group_usage(&rows, baton::usage::UsageGroup::Model);
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].0, "gpt-6.1-sol");
    assert_eq!(models[0].1.turns, 2);
    assert_eq!(models[0].1.cost_usd, Some(0.03));
    assert_eq!(models[1].0, "unknown");

    let providers = baton::usage::group_usage(&rows, baton::usage::UsageGroup::Provider);
    assert_eq!(
        providers
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>(),
        vec!["claude", "codex"]
    );
}

#[test]
fn usage_by_model_reads_recorded_history() {
    let home = tempfile::tempdir().unwrap();
    {
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "usage thread".to_string(),
                cwd: home.path().to_string_lossy().to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: Some("gpt-6.1-sol".to_string()),
            })
            .unwrap();
        store
            .add_usage(
                &thread.id,
                1,
                ProviderId::Codex,
                Some("gpt-6.1-sol"),
                &TurnUsage {
                    input_tokens: 12,
                    output_tokens: 3,
                    cache_read_tokens: 6,
                    cache_creation_tokens: 0,
                    cost_usd: Some(0.01),
                },
            )
            .unwrap();
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["usage", "--by", "model"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("gpt-6.1-sol"), "{stdout}");
    assert!(stdout.contains("1 turns"), "{stdout}");
    assert!(stdout.contains("in 18"), "{stdout}");

    let json_output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["usage", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        json_output.status.success(),
        "{}",
        String::from_utf8_lossy(&json_output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&json_output.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    let threads = value["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["turns"], 1);
    assert_eq!(threads[0]["input_tokens"], 12);
    assert_eq!(threads[0]["provider"], "codex");
    assert_eq!(threads[0]["model"], "gpt-6.1-sol");

    let grouped_json = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["usage", "--by", "model", "--json"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        grouped_json.status.success(),
        "{}",
        String::from_utf8_lossy(&grouped_json.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&grouped_json.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["by"], "model");
    let groups = value["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["key"], "gpt-6.1-sol");
    assert_eq!(groups[0]["turns"], 1);
    assert!(
        (groups[0]["cost_usd"].as_f64().unwrap() - 0.01).abs() < 1e-9,
        "{}",
        groups[0]["cost_usd"]
    );

    let rejected = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["usage", "--by", "fortnight"])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("invalid value"),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
}

#[test]
fn side_chat_marks_the_source_and_leaves_it_unchanged() {
    let store = BatonStore::memory().unwrap();
    let source = store
        .create_thread(NewThread {
            title: "source".to_string(),
            cwd: "/tmp/side-chat".to_string(),
            provider_key: None,
            current_provider: ProviderId::Codex,
            current_model: None,
        })
        .unwrap();
    store
        .add_message(&source.id, 1, "user", None, None, "hello")
        .unwrap();
    let side = store.fork_thread(&source.id, "source (side chat)").unwrap();
    store.mark_side_chat(&side.id, &source.id).unwrap();

    let marked = store.side_chat_source(&side.id).unwrap().expect("source");
    assert_eq!(marked.id, source.id);
    assert!(store.side_chat_source(&source.id).unwrap().is_none());
    assert_eq!(store.list_messages(&source.id).unwrap().len(), 1);
    assert_eq!(store.list_messages(&side.id).unwrap().len(), 1);
    assert_eq!(side.title, "source (side chat)");
}

#[test]
fn tui_refuses_a_non_interactive_terminal() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("-C")
        .arg(cwd.path())
        .env("BATON_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("baton should exit on a non-interactive terminal");
    assert!(!output.status.success(), "{:?}", output.status);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("interactive terminal"),
        "stderr did not name the terminal requirement: {stderr}"
    );
}

#[test]
fn status_json_reports_an_empty_state_with_a_closed_stdin() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", cwd.path().to_str().unwrap(), "status", "--json"])
        .env("BATON_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("status should exit");
    assert!(
        output.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("status --json must print JSON");
    assert!(value["thread_id"].is_null(), "{value}");
    assert_eq!(value["turn_count"], 0, "{value}");
    assert_eq!(value["next_action"], "start a thread with baton", "{value}");
}

#[test]
fn status_text_reports_an_empty_state() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["-C", cwd.path().to_str().unwrap(), "status"])
        .env("BATON_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("status should exit");
    assert!(output.status.success(), "{:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("no thread in this directory yet"),
        "{stdout}"
    );
}

#[test]
fn exec_usage_errors_exit_two() {
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .arg("exec")
        .env("BATON_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("exec should exit");
    assert_eq!(output.status.code(), Some(2), "{:?}", output.status);
}

#[cfg(unix)]
#[test]
fn exec_runs_a_configured_agent_end_to_end() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let server = cwd.path().join("fake-acp.py");
    std::fs::write(
        &server,
        r#"#!/usr/bin/env python3
import json, sys
sys.stderr.write("AGENT_API_KEY=sk-agent-secret\n")
sys.stderr.flush()
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    ident = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": ident, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": ident, "result": {"sessionId": "fake-session"}})
    elif method in ("session/set_model", "session/set_mode", "session/set_config_option"):
        send({"jsonrpc": "2.0", "id": ident, "result": {}})
    elif method == "session/prompt":
        sys.stderr.write("AGENT_API_KEY=sk-agent-secret\n")
        sys.stderr.flush()
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "fake-session",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "fake agent says hi"}}}})
        send({"jsonrpc": "2.0", "id": ident, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&server).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(0o755);
    std::fs::set_permissions(&server, perms).unwrap();
    std::fs::write(
        home.path().join("config.json"),
        format!(
            r#"{{"agents":{{"my-agent":{{"command":"{}","model":"fake-1"}}}}}}"#,
            server.display()
        ),
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["exec", "-p", "my-agent", "say hi", "--json"])
        .env("BATON_HOME", home.path())
        .current_dir(cwd.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("exec should exit");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json result");
    assert_eq!(value["ok"], true, "{stdout}");
    assert_eq!(value["phase"], "completed", "{stdout}");
    assert_eq!(value["text"], "fake agent says hi", "{stdout}");
    assert!(
        !stdout.contains("sk-agent-secret"),
        "a provider's stderr never reaches stdout: {stdout}"
    );
    assert!(
        !stderr.contains("sk-agent-secret"),
        "a provider's stderr never reaches Baton's stderr: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn exec_attaches_a_configured_agent_thread() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let server = cwd.path().join("fake-acp.py");
    std::fs::write(
        &server,
        r#"#!/usr/bin/env python3
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    ident = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": ident, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": ident, "result": {"sessionId": "fake-session"}})
    elif method in ("session/resume", "session/load", "session/set_model", "session/set_mode", "session/set_config_option"):
        send({"jsonrpc": "2.0", "id": ident, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "fake-session",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "fake agent says hi"}}}})
        send({"jsonrpc": "2.0", "id": ident, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.path().join("config.json"),
        format!(
            r#"{{"agents":{{"my-agent":{{"command":"{}","model":"fake-1"}}}}}}"#,
            server.display()
        ),
    )
    .unwrap();

    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
            .args(args)
            .env("BATON_HOME", home.path())
            .current_dir(cwd.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .expect("exec should exit")
    };

    let first = run(&["exec", "-p", "my-agent", "first", "--json"]);
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(first.status.success(), "{stderr}");
    let first_json: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&first.stdout).trim()).unwrap();
    let thread_id = first_json["thread_id"]
        .as_str()
        .expect("thread id")
        .to_string();

    let second = run(&[
        "exec", "-t", &thread_id, "-p", "my-agent", "second", "--json",
    ]);
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(second.status.success(), "{stderr}");
    assert!(
        !stderr.contains("cannot switch an existing thread"),
        "{stderr}"
    );
    let second_json: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&second.stdout).trim()).unwrap();
    assert_eq!(second_json["thread_id"], thread_id);
    assert_eq!(second_json["text"], "fake agent says hi");
}

#[test]
fn exec_refuses_a_provider_name_it_cannot_resolve() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["exec", "-p", "nonsense", "hi"])
        .env("BATON_HOME", home.path())
        .current_dir(cwd.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("exec should exit");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("unknown provider nonsense"),
        "the refusal names the provider: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn exec_sigint_terminates_the_process_by_signal() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let bin = cwd.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let harness = bin.join("codex");
    std::fs::write(
        &harness,
        "#!/bin/sh\necho started > harness-started\nsleep 30\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&harness, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "-C",
            cwd.path().to_str().unwrap(),
            "exec",
            "-p",
            "codex",
            "interrupt me",
        ])
        .env("BATON_HOME", home.path())
        .env("PATH", path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("exec should start");
    // The fake harness writes its marker from the provider process, so the
    // signal lands after Baton has started a turn.
    let marker = cwd.path().join("harness-started");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !marker.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        marker.exists(),
        "the fake harness did not start before the interrupt"
    );
    let pid = child.id() as i32;
    let _ = unsafe { libc::kill(-pid, libc::SIGINT) };
    let status = child.wait().expect("exec should exit");
    assert_eq!(status.signal(), Some(libc::SIGINT), "{status:?}");
}

fn seed_wait_run(home: &Path) {
    let store = BatonStore::open(&home.join("baton.sqlite")).unwrap();
    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-wait-1",
            "wait me",
            ProviderId::Codex,
            "model-1",
            Some("one worker"),
            r#"{"summary":"one worker","tasks":[{"title":"worker","provider":"codex","prompt":"do it"}]}"#,
            false,
        ))
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-wait-1",
            run_id: "run-wait-1",
            position: 1,
            title: "worker",
            provider: &ProviderId::Codex.into(),
            model: "model-1",
            prompt: "do it",
            worktree_path: None,
            branch: None,
            commit_sha: None,
            thread_id: None,
            status: "running",
            text: None,
            error: None,
            created_at: "2026-12-02T00:00:00Z",
            finished_at: None,
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
}

#[test]
fn runs_wait_times_out_on_a_running_run() {
    let home = tempfile::tempdir().unwrap();
    seed_wait_run(home.path());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "runs",
            "wait",
            "run-wait",
            "--timeout-seconds",
            "1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["timed_out"], true, "{value}");
    assert_eq!(value["status"], "running", "{value}");
}

#[test]
fn runs_wait_times_out_on_a_pending_run() {
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "runs",
            "wait",
            "run-pending-1",
            "--timeout-seconds",
            "1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["timed_out"], true, "{value}");
    assert_eq!(value["status"], "starting", "{value}");
    assert_eq!(value["run_id"], "run-pending-1", "{value}");
}

#[test]
fn runs_wait_reports_a_non_ascii_pending_id_without_panicking() {
    let home = tempfile::tempdir().unwrap();
    drop(BatonStore::open(&home.path().join("baton.sqlite")).unwrap());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "runs",
            "wait",
            "1234567é",
            "--timeout-seconds",
            "1",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["timed_out"], true, "{value}");
    assert_eq!(value["status"], "starting", "{value}");
    assert_eq!(value["run_id"], "1234567é", "{value}");
}

#[test]
fn runs_wait_returns_when_a_pending_run_appears() {
    let home = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "runs",
            "wait",
            "run-pending-2",
            "--timeout-seconds",
            "5",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut waiting = String::new();
    std::io::BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut waiting)
        .unwrap();
    assert!(waiting.contains("waiting for run"), "{waiting}");
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    store
        .create_orchestration_run(&NewOrchestrationRun::new(
            "run-pending-2",
            "pending me",
            ProviderId::Codex,
            "model-1",
            Some("one worker"),
            r#"{"summary":"one worker","tasks":[{"title":"worker","provider":"codex","prompt":"do it"}]}"#,
            false,
        ))
        .unwrap();
    store
        .add_orchestration_task(&NewOrchestrationTask {
            id: "task-pending-2",
            run_id: "run-pending-2",
            position: 1,
            title: "worker",
            provider: &ProviderId::Codex.into(),
            model: "model-1",
            prompt: "do it",
            worktree_path: None,
            branch: None,
            commit_sha: None,
            thread_id: None,
            status: "running",
            text: None,
            error: None,
            created_at: "2026-12-02T00:00:00Z",
            finished_at: None,
            snapshot_base: None,
            snapshot_tree: None,
            reasoning_effort: None,
        })
        .unwrap();
    store
        .update_orchestration_task_success("task-pending-2", Some("done"), None, true)
        .unwrap();
    store
        .finish_orchestration_run("run-pending-2", "completed")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["timed_out"], false, "{value}");
    assert_eq!(value["status"], "completed", "{value}");
    assert_eq!(value["summary"], "one worker", "{value}");
}

#[test]
fn runs_wait_returns_when_another_writer_settles_the_run() {
    let home = tempfile::tempdir().unwrap();
    seed_wait_run(home.path());
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_baton"))
        .args([
            "runs",
            "wait",
            "run-wait",
            "--timeout-seconds",
            "5",
            "--json",
        ])
        .env("BATON_HOME", home.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The JSON waiter reports its readiness on stderr, so the test settles the
    // run only after the first poll is underway rather than after a sleep.
    let mut waiting = String::new();
    std::io::BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut waiting)
        .unwrap();
    assert!(waiting.contains("waiting for run"), "{waiting}");
    let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
    store
        .update_orchestration_task_success("task-wait-1", Some("done"), None, true)
        .unwrap();
    store
        .finish_orchestration_run("run-wait-1", "completed")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["timed_out"], false, "{value}");
    assert_eq!(value["status"], "completed", "{value}");
    assert_eq!(value["summary"], "one worker", "{value}");
}
