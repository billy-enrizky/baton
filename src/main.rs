use baton::{
    acp_registry, activity, adapters, attach, audit, checkpoints, claim, cli, config, doctor,
    exec_events, files, grants, grep, host, inbox, keychain, launch_log, linear, mcp, mcp_secret,
    orchestrate, paths, process, project_config, project_setup, provider_runtime, resume, roles,
    runtime, sanitize, scanner, schedule, serve, shell, skills_registry, status, store, sync,
    tasks, tui, types, usage, worktree,
};

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use adapters::TurnEvent;
use config::resolve_config;
use runtime::{run_engine, EngineCommand, EngineEvent, EngineInput};
use store::{BatonStore, NewThread};
use types::{
    is_effort_clear, normalize_reasoning_effort, PermissionMode, ProviderId, ProviderKey,
    SessionMode, TurnPhase,
};
use usage::{cache_hit_rate, format_usage_line, group_usage, sum_usage, UsageGroup};

#[derive(Debug, PartialEq, Eq)]
enum UpdatePlan {
    Brew,
    Cargo { root: PathBuf },
    Manual(String),
}

fn is_homebrew_path(path: &Path) -> bool {
    const PREFIXES: &[&str] = &[
        "/opt/homebrew/Cellar/",
        "/opt/homebrew/bin/",
        "/usr/local/Cellar/",
        "/home/linuxbrew/.linuxbrew/Cellar/",
        "/home/linuxbrew/.linuxbrew/bin/",
    ];
    let path = path.to_string_lossy();
    PREFIXES.iter().any(|prefix| path.starts_with(prefix))
}

fn path_under_home(path: &Path, home: &Path) -> bool {
    if cfg!(windows) {
        let path = path.to_string_lossy().to_ascii_lowercase();
        let home = home.to_string_lossy().to_ascii_lowercase();
        path == home || path.starts_with(&format!("{home}\\"))
    } else {
        path == home || path.starts_with(home)
    }
}

fn update_plan(exe: &Path, home: &Path) -> UpdatePlan {
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    if is_homebrew_path(&exe) {
        return UpdatePlan::Brew;
    }
    let is_binary = exe
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "baton" | "baton.exe"));
    let bin = exe.parent();
    let root = bin.and_then(Path::parent);
    if is_binary
        && bin
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            == Some("bin")
        && root.is_some_and(|root| path_under_home(root, home))
    {
        return UpdatePlan::Cargo {
            root: root.expect("checked root").to_path_buf(),
        };
    }
    UpdatePlan::Manual(format!(
        "cannot identify the install at {}. Upgrade with `brew upgrade billy-enrizky/baton/baton`, `curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh`, or `cargo install --git https://github.com/billy-enrizky/baton --locked --force`",
        exe.display()
    ))
}

fn run_update(exe: &Path, home: &Path, cwd: &Path) -> Result<()> {
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    match update_plan(exe, home) {
        UpdatePlan::Brew => {
            println!("updating Homebrew install...");
            let status = std::process::Command::new("brew")
                .args(["upgrade", "billy-enrizky/baton/baton"])
                .status()?;
            if !status.success() {
                anyhow::bail!("brew upgrade failed");
            }
        }
        UpdatePlan::Cargo { root } => {
            println!("updating Cargo install at {}...", root.display());
            let status = std::process::Command::new("cargo")
                .args([
                    "install",
                    "--git",
                    "https://github.com/billy-enrizky/baton",
                    "--locked",
                    "--force",
                    "--root",
                ])
                .arg(&root)
                .status()?;
            if !status.success() {
                anyhow::bail!("cargo install failed");
            }
        }
        UpdatePlan::Manual(message) => {
            if exe.starts_with(cwd.join("target")) && cwd.join("Cargo.toml").is_file() {
                println!("updating source checkout...");
                let status = std::process::Command::new("cargo")
                    .args(["install", "--path", ".", "--locked", "--force"])
                    .current_dir(&cwd)
                    .status()?;
                if !status.success() {
                    anyhow::bail!("cargo install failed");
                }
            } else {
                anyhow::bail!("{message}");
            }
        }
    }
    println!("baton updated");
    Ok(())
}

fn main() {
    let started = Instant::now();
    if let Err(error) = main_result(started) {
        if let Some(refusal) = error.downcast_ref::<store::ClientRefusal>() {
            eprintln!("baton: {refusal}");
            std::process::exit(refusal.exit_code());
        }
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn main_result(started: Instant) -> Result<()> {
    let cli = cli::Cli::parse();
    let launch_dir = std::env::current_dir()?;
    if let Some(grok_home) = cli
        .grok_home
        .as_deref()
        .filter(|path| !path.trim().is_empty())
    {
        // The Grok ACP child reads its session store from GROK_HOME. Keep the
        // selected home on every spawned `grok` process, including resume.
        std::env::set_var("GROK_HOME", grok_home);
    }
    if let Some(codex_home) = cli.codex_home.as_deref().filter(|path| !path.is_empty()) {
        // Native Codex profiles and the app-server both resolve against
        // CODEX_HOME. Resolve a relative flag before exporting it so a resume
        // child changing to the thread directory still reaches the selected
        // home; keep an absolute home unchanged.
        let codex_home = Path::new(codex_home);
        let codex_home = if codex_home.is_absolute() {
            codex_home.to_path_buf()
        } else {
            launch_dir.join(codex_home)
        };
        std::env::set_var("CODEX_HOME", codex_home);
    }
    let cwd = cli.cwd.clone().map(PathBuf::from).unwrap_or(launch_dir);
    let command = cli
        .command
        .clone()
        .unwrap_or(cli::Commands::Chat { ssh: None });
    if matches!(
        &command,
        cli::Commands::Chat { ssh: None } | cli::Commands::Serve { .. }
    ) {
        launch_log::install(&paths::baton_home());
    }
    if let cli::Commands::Exec {
        ssh: Some(host),
        prompt,
        json,
        stream_json,
        timeout_secs,
        no_review,
        no_handoff,
        preview_handoff,
        yes,
    } = &command
    {
        if cli.mode.is_some() {
            anyhow::bail!(
                "--mode applies to the interactive TUI; use `baton orchestrate` for a non-interactive run"
            );
        }
        if cli.host_id.is_some() {
            anyhow::bail!("--host-id cannot be combined with --ssh");
        }
        let prompt = prompt.join(" ");
        if prompt.is_empty() {
            eprintln!("usage: baton exec [--ssh <host>] <prompt>");
            std::process::exit(2);
        }
        let managed = baton::policy::load()?;
        ensure_remote_allowed(managed.as_ref())?;
        let cwd_arg = cli
            .cwd
            .clone()
            .unwrap_or_else(|| cwd.to_string_lossy().to_string());
        let remote = baton::ssh_exec::SshExec {
            host: host.clone(),
            remote_baton: baton::ssh_exec::remote_baton(),
            ssh_config: baton::ssh_exec::ssh_config(),
            cwd: cwd_arg,
            thread: cli.thread.clone(),
            provider: cli.provider.clone(),
            model: cli.model.clone(),
            effort: cli.effort.clone(),
            timeout: (*timeout_secs > 0).then_some(*timeout_secs),
            yolo: cli.yolo,
            full_auto: cli.full_auto,
            plan: cli.plan,
            json: *json,
            stream_json: *stream_json,
            no_review: *no_review,
            no_handoff: *no_handoff,
            preview_handoff: *preview_handoff,
            yes: *yes,
            claude_home: cli.claude_home.clone(),
            codex_home: cli.codex_home.clone(),
            prompt,
        };
        let code = remote.run()?;
        std::process::exit(code);
    }
    if let cli::Commands::Spawn {
        ssh: Some(host),
        prompt,
        json,
    } = &command
    {
        if cli.mode.is_some() {
            anyhow::bail!("--mode applies to the interactive TUI; omit it for spawn");
        }
        if cli.thread.is_some() {
            anyhow::bail!("spawn creates a new worker thread; omit --thread");
        }
        if cli.host_id.is_some() {
            anyhow::bail!("--host-id cannot be combined with --ssh");
        }
        let prompt = prompt.join(" ");
        if prompt.trim().is_empty() {
            anyhow::bail!("usage: baton spawn [--ssh <host>] <task>");
        }
        let managed = baton::policy::load()?;
        ensure_remote_allowed(managed.as_ref())?;
        let cwd_arg = cli
            .cwd
            .clone()
            .unwrap_or_else(|| cwd.to_string_lossy().to_string());
        let remote = baton::ssh_exec::SshSpawn {
            host: host.clone(),
            remote_baton: baton::ssh_exec::remote_baton(),
            ssh_config: baton::ssh_exec::ssh_config(),
            cwd: cwd_arg,
            provider: cli.provider.clone(),
            model: cli.model.clone(),
            effort: cli.effort.clone(),
            yolo: cli.yolo,
            full_auto: cli.full_auto,
            plan: cli.plan,
            json: *json,
            claude_home: cli.claude_home.clone(),
            codex_home: cli.codex_home.clone(),
            prompt,
        };
        let code = remote.run()?;
        std::process::exit(code);
    }
    if let cli::Commands::Chat { ssh: Some(host) } = &command {
        if cli.host_id.is_some() {
            anyhow::bail!("--host-id cannot be combined with --ssh");
        }
        let managed = baton::policy::load()?;
        ensure_remote_allowed(managed.as_ref())?;
        let cwd_arg = cli
            .cwd
            .clone()
            .unwrap_or_else(|| cwd.to_string_lossy().to_string());
        let remote = baton::ssh_exec::SshChat {
            host: host.clone(),
            remote_baton: baton::ssh_exec::remote_baton(),
            ssh_config: baton::ssh_exec::ssh_config(),
            cwd: cwd_arg,
            thread: cli.thread.clone(),
            provider: cli.provider.clone(),
            model: cli.model.clone(),
            effort: cli.effort.clone(),
            mode: cli.mode.clone(),
            yolo: cli.yolo,
            full_auto: cli.full_auto,
            plan: cli.plan,
            claude_home: cli.claude_home.clone(),
            codex_home: cli.codex_home.clone(),
            cursor_home: cli.cursor_home.clone(),
            grok_home: cli.grok_home.clone(),
            prompt: cli.prompt.clone(),
        };
        let code = remote.run()?;
        std::process::exit(code);
    }
    if let cli::Commands::Worktrees {
        command,
        restore,
        clean,
        force,
        run,
        json,
        ssh: Some(host),
    } = &command
    {
        if cli.host_id.is_some() {
            anyhow::bail!("--host-id cannot be combined with --ssh");
        }
        let cwd_arg = cli
            .cwd
            .clone()
            .unwrap_or_else(|| cwd.to_string_lossy().to_string());
        let create = command.as_ref().and_then(|command| match command {
            cli::WorktreesCommand::Create {
                title,
                repo,
                branch,
                json,
            } => Some(baton::ssh_exec::SshWorktreeCreate {
                title: title.clone(),
                repo: repo
                    .iter()
                    .map(|path| path.to_string_lossy().to_string())
                    .collect(),
                branch: branch.clone(),
                json: *json,
            }),
            cli::WorktreesCommand::RenameBranch { .. } => None,
            cli::WorktreesCommand::Ship { .. } => None,
            cli::WorktreesCommand::Pr { .. } => None,
        });
        let rename = command.as_ref().and_then(|command| match command {
            cli::WorktreesCommand::RenameBranch {
                folder,
                branch,
                json,
            } => Some(baton::ssh_exec::SshWorktreeRename {
                folder: folder.to_string_lossy().to_string(),
                branch: branch.clone(),
                json: *json,
            }),
            cli::WorktreesCommand::Create { .. } => None,
            cli::WorktreesCommand::Ship { .. } => None,
            cli::WorktreesCommand::Pr { .. } => None,
        });
        let ship = command.as_ref().and_then(|command| match command {
            cli::WorktreesCommand::Ship { folder, json } => {
                Some(baton::ssh_exec::SshWorktreeShip {
                    folder: folder.to_string_lossy().to_string(),
                    json: *json,
                })
            }
            cli::WorktreesCommand::Create { .. }
            | cli::WorktreesCommand::RenameBranch { .. }
            | cli::WorktreesCommand::Pr { .. } => None,
        });
        let pr = command.as_ref().and_then(|command| match command {
            cli::WorktreesCommand::Pr { folder, json } => Some(baton::ssh_exec::SshWorktreePr {
                folder: folder.to_string_lossy().to_string(),
                json: *json,
            }),
            cli::WorktreesCommand::Create { .. }
            | cli::WorktreesCommand::RenameBranch { .. }
            | cli::WorktreesCommand::Ship { .. } => None,
        });
        let remote = baton::ssh_exec::SshWorktrees {
            host: host.clone(),
            remote_baton: baton::ssh_exec::remote_baton(),
            ssh_config: baton::ssh_exec::ssh_config(),
            cwd: cwd_arg,
            create,
            rename,
            ship,
            pr,
            restore: restore
                .as_ref()
                .map(|folder| folder.to_string_lossy().to_string()),
            clean: *clean,
            force: *force,
            run: run.clone(),
            json: *json,
        };
        let managed = baton::policy::load()?;
        ensure_remote_allowed(managed.as_ref())?;
        let code = remote.run()?;
        std::process::exit(code);
    }
    let home = paths::baton_home();
    config::validate_provider_overrides(&home)?;
    let requested_effort = match cli.effort.as_deref() {
        Some(value) if is_effort_clear(value) => None,
        Some(value) => Some(normalize_reasoning_effort(value).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid --effort \"{value}\"; use one token such as low, medium, high, xhigh, or max"
            )
        })?),
        None => None,
    };
    let cli_prompt = cli.prompt.clone();
    if cli.host_id.is_some() && !matches!(&command, cli::Commands::Exec { .. }) {
        anyhow::bail!("--host-id is reserved for internal child processes");
    }

    if let cli::Commands::Policy {
        command: cli::PolicyCommand::Sign { file, key, url },
    } = &command
    {
        let policy = baton::policy::load_document(file)?;
        if policy.remote.is_some() {
            anyhow::bail!(
                "{} points at a remote policy; sign the policy to publish there instead",
                file.display()
            );
        }
        let private_key =
            std::fs::read(key).with_context(|| format!("cannot read {}", key.display()))?;
        let token = baton::policy_remote::sign_remote_policy(&policy, url, &private_key)?;
        println!("{token}");
        return Ok(());
    }

    if let cli::Commands::Policy {
        command: cli::PolicyCommand::Check { file, json },
    } = &command
    {
        let loaded = baton::policy::load_from(file)?;
        if *json {
            println!("{}", serde_json::to_string_pretty(&loaded.summary_json())?);
        } else {
            println!("policy ok | {} | {}", loaded.source, loaded.fingerprint);
            println!("organization | {}", loaded.organization());
            match loaded.max_permission_mode() {
                Some(cap) => println!("max permission mode | {cap}"),
                None => println!("max permission mode | none"),
            }
            match loaded.allowed_provider_names() {
                Some(names) => println!("allowed providers | {names}"),
                None => println!("allowed providers | all"),
            }
            println!(
                "configured agents | {}",
                if loaded.configured_agents_allowed() {
                    "allowed"
                } else {
                    "denied"
                }
            );
            println!(
                "remote access | {}",
                if loaded.allow_remote() {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            match loaded.update_feed_url() {
                Some(feed) => println!("updates | {} | {feed}", loaded.update_mode()),
                None => println!("updates | {}", loaded.update_mode()),
            }
            print_policy_keymap(&loaded);
            for (key, setting) in loaded.policy.settings.iter().flatten() {
                println!("setting | {key}={}", setting.value.display());
            }
        }
        return Ok(());
    }
    let policy = baton::policy::load()?;
    if matches!(&command, cli::Commands::Update) {
        if let Some(reason) = policy.as_ref().and_then(|policy| policy.update_denial()) {
            anyhow::bail!("{reason}");
        }
    }
    if command_requires_remote(&command) {
        ensure_remote_allowed(policy.as_ref())?;
    }
    let serving = matches!(&command, cli::Commands::Serve { .. });
    let read_only_client = matches!(
        &command,
        cli::Commands::Attach { .. }
            | cli::Commands::Audit { .. }
            | cli::Commands::NativeHost { .. }
    );
    let hosted_child = cli.host_id.is_some();
    if !serving && !hosted_child && !read_only_client {
        reap_startup_processes();
    }
    if !hosted_child
        && !read_only_client
        && !matches!(
            &command,
            cli::Commands::Chat { .. } | cli::Commands::Serve { .. } | cli::Commands::Runs { .. }
        )
    {
        reconcile_startup_orchestrations();
    }

    let permission_override = if cli.yolo {
        Some(PermissionMode::BypassPermissions)
    } else if cli.full_auto {
        Some(PermissionMode::AcceptEdits)
    } else if cli.plan {
        Some(PermissionMode::Plan)
    } else {
        None
    };
    if let (Some(policy), Some(mode)) = (policy.as_ref(), permission_override) {
        if !policy.within_cap(mode) {
            let cap = policy
                .max_permission_mode()
                .map(|cap| cap.as_str())
                .unwrap_or("default");
            anyhow::bail!(
                "{} policy caps permission mode at {cap}; {} is not available",
                policy.organization(),
                mode
            );
        }
    }
    let permission_mode = capped_permission_mode(
        policy.as_ref(),
        permission_override.unwrap_or(PermissionMode::Default),
    );

    match command {
        cli::Commands::Policy { command } => match command {
            cli::PolicyCommand::Show { json } => {
                match policy.as_ref() {
                    Some(loaded) => {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&loaded.summary_json())?);
                        } else {
                            println!("source | {}", loaded.source);
                            println!("fingerprint | {}", loaded.fingerprint);
                            println!("organization | {}", loaded.organization());
                            match loaded.max_permission_mode() {
                                Some(cap) => println!("max permission mode | {cap}"),
                                None => println!("max permission mode | none"),
                            }
                            match loaded.allowed_provider_names() {
                                Some(names) => println!("allowed providers | {names}"),
                                None => println!("allowed providers | all"),
                            }
                            println!(
                                "configured agents | {}",
                                if loaded.configured_agents_allowed() {
                                    "allowed"
                                } else {
                                    "denied"
                                }
                            );
                            println!(
                                "remote access | {}",
                                if loaded.allow_remote() {
                                    "enabled"
                                } else {
                                    "disabled"
                                }
                            );
                            match loaded.update_feed_url() {
                                Some(feed) => {
                                    println!("updates | {} | {feed}", loaded.update_mode())
                                }
                                None => println!("updates | {}", loaded.update_mode()),
                            }
                            print_policy_keymap(loaded);
                            for (key, setting) in loaded.policy.settings.iter().flatten() {
                                println!("setting | {key}={}", setting.value.display());
                            }
                        }
                    }
                    None => {
                        if json {
                            println!("{}", serde_json::json!({ "installed": false }));
                        } else {
                            println!("no managed policy is installed");
                        }
                    }
                }
                Ok(())
            }
            cli::PolicyCommand::Check { .. } => {
                unreachable!("policy check is handled before the installed policy load")
            }
            cli::PolicyCommand::Sign { .. } => {
                unreachable!("policy sign is handled before the installed policy load")
            }
        },
        cli::Commands::Roles { json } => {
            let registry = roles::load(&home)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "config_path": registry.config_path.display().to_string(),
                        "roles": registry.roles.iter().map(|role| serde_json::json!({
                            "name": role.id.as_str(),
                            "provider": role.provider.as_str(),
                            "model": role.model,
                            "effort": role.effort,
                            "hook_events": role.hook_events,
                            "config_source": role.config_source.as_str(),
                            "prompt_source": role.prompt_source.as_str(),
                            "prompt_path": role.prompt_path.display().to_string(),
                        })).collect::<Vec<_>>(),
                        "hooks": registry.hooks,
                    }))?
                );
            } else {
                println!("role          provider/model                       config   prompt");
                for role in &registry.roles {
                    let model = format!("{}/{}", role.provider, role.model);
                    let model = sanitize::sanitize_terminal_text(&model);
                    println!(
                        "{:<13} {:<38} {:<8} {}",
                        role.id.as_str(),
                        model,
                        role.config_source.as_str(),
                        role.prompt_source.as_str()
                    );
                }
                let config_path = registry.config_path.display().to_string();
                let config_path = sanitize::sanitize_terminal_text(&config_path);
                println!("config: {config_path}");
                let hook_events = registry.hooks.keys().cloned().collect::<Vec<_>>();
                println!(
                    "hooks: {}",
                    if hook_events.is_empty() {
                        "none".to_string()
                    } else {
                        hook_events.join(", ")
                    }
                );
            }
            Ok(())
        }
        cli::Commands::Exec {
            prompt,
            ssh: _,
            json,
            stream_json,
            timeout_secs,
            no_review,
            no_handoff,
            preview_handoff,
            yes,
        } => {
            if cli.mode.is_some() {
                anyhow::bail!(
                    "--mode applies to the interactive TUI; use `baton orchestrate` for a non-interactive run"
                );
            }
            let prompt = prompt.join(" ");
            if prompt.is_empty() {
                eprintln!("usage: baton exec <prompt>");
                std::process::exit(2);
            }
            claim::ensure_installation_id(&home)?;
            let store = Arc::new(Mutex::new(open_store(cli.host_id.as_deref())?));
            let resolved = resolve_config(&home, &cwd);
            // A name Baton cannot resolve must never fall back to the default
            // harness: that would run the turn somewhere the user did not ask.
            let (requested_provider, requested_agent) = match cli.provider.as_deref() {
                Some(value) => {
                    let key = crate::types::ProviderKey::parse(value)
                        .ok_or_else(|| anyhow::anyhow!("unknown provider {value}"))?;
                    match key.builtin() {
                        Some(provider) => (Some(provider), None),
                        None => {
                            let configured = crate::config::configured_agents(&home)
                                .unwrap_or_default()
                                .contains_key(&key);
                            if configured {
                                (None, Some(key))
                            } else {
                                anyhow::bail!("unknown provider {key}");
                            }
                        }
                    }
                }
                None => (None, None),
            };
            if let Some(provider) = requested_provider {
                if let Some(hint) = doctor::missing_provider_hint(provider) {
                    anyhow::bail!(hint);
                }
            }
            let is_new = cli.thread.is_none();
            let mut thread = if let Some(thread_id) = cli.thread.as_deref() {
                let guard = store.lock().unwrap();
                resolve_thread(&guard, thread_id)?
            } else {
                let provider = requested_provider
                    .unwrap_or_else(|| default_provider_from_configs(&home, &cwd));
                let agent_model = requested_agent.as_ref().and_then(|key| {
                    crate::config::configured_agents(&home)
                        .ok()
                        .and_then(|agents| agents.get(key).and_then(|agent| agent.model.clone()))
                });
                // Keep the model unset unless the caller named one (or a
                // configured agent carries its own): an inherited model must
                // follow later profile/config edits.
                let model = cli.model.clone().or(agent_model);
                let provider_key = requested_agent.clone();
                let mut thread = store.lock().unwrap().draft_thread(crate::store::NewThread {
                    title: baton::handoff::derive_title(&prompt),
                    cwd: cwd.to_string_lossy().to_string(),
                    current_provider: provider,
                    provider_key,
                    current_model: model,
                });
                thread.reasoning_effort = requested_effort.clone();
                thread
            };
            if !is_new {
                if let Some(agent) = requested_agent.as_ref() {
                    if thread.provider_key != *agent {
                        anyhow::bail!(
                            "agent {agent} cannot switch an existing thread yet; start a new thread with -p {agent}"
                        );
                    }
                }
            }
            if requested_effort.is_some() {
                let target = requested_provider
                    .map(ProviderKey::from)
                    .unwrap_or_else(|| thread.provider_key.clone());
                if !target.supports_effort() {
                    anyhow::bail!(
                        "{target} does not support --effort; use a harness that advertises one"
                    );
                }
            }
            let mut skip_handoff = no_handoff;
            if preview_handoff && is_new {
                eprintln!("no handoff needed for a new thread");
                return Ok(());
            }
            let interactive_handoff = !is_new
                && !no_handoff
                && !yes
                && !preview_handoff
                && std::io::stdin().is_terminal()
                && std::io::stderr().is_terminal();
            if !is_new && (preview_handoff || interactive_handoff) {
                let target_provider = requested_provider.unwrap_or(thread.current_provider);
                if let Some(hint) = doctor::missing_provider_hint(target_provider) {
                    anyhow::bail!(hint);
                }
                let preview = {
                    let guard = store.lock().unwrap();
                    baton::handoff::preview_from_store(
                        &guard,
                        &thread,
                        target_provider,
                        &home,
                        &prompt,
                    )?
                };
                if preview_handoff {
                    match preview {
                        Some(preview) => {
                            println!("{}", preview.payload);
                            eprintln!(
                                "handoff preview: {} unseen turn(s) for {target_provider}",
                                preview.unseen
                            );
                        }
                        None => eprintln!(
                            "no handoff needed; {target_provider} has seen every prior turn"
                        ),
                    }
                    return Ok(());
                }
                if let Some(preview) = preview {
                    eprintln!("{}", preview.payload);
                    eprint!("send this handoff? [y]es with handoff, [n]o handoff, [c]ancel: ");
                    std::io::stderr().flush()?;
                    let mut answer = String::new();
                    std::io::stdin().lock().read_line(&mut answer)?;
                    match baton::handoff::parse_handoff_answer(&answer) {
                        baton::handoff::HandoffChoice::Send => {}
                        baton::handoff::HandoffChoice::Skip => {
                            skip_handoff = true;
                            eprintln!("sending without a handoff");
                        }
                        baton::handoff::HandoffChoice::Cancel => {
                            eprintln!("handoff cancelled; no turn was sent");
                            return Ok(());
                        }
                    }
                }
            }
            if !is_new {
                let guard = store.lock().unwrap();
                if let Some(provider) = requested_provider {
                    if provider != thread.current_provider {
                        let model = cli.model.clone();
                        guard.set_thread_provider(&thread.id, provider, model.clone())?;
                        thread.current_provider = provider;
                        thread.provider_key = provider.into();
                        thread.current_model = model;
                        if !provider.supports_effort() {
                            guard.set_thread_effort(&thread.id, None)?;
                            thread.reasoning_effort = None;
                        }
                    } else if let Some(model) = cli.model.clone() {
                        guard.set_thread_model(&thread.id, &model)?;
                        thread.current_model = Some(model);
                    }
                } else if let Some(model) = cli.model.clone() {
                    guard.set_thread_model(&thread.id, &model)?;
                    thread.current_model = Some(model);
                }
                if permission_override.is_some() {
                    guard.set_thread_permission_mode(&thread.id, permission_mode)?;
                }
            }
            let provider = thread.current_provider;
            // A configured agent is not a built-in harness: it has no install
            // hint and no effort levels.
            if requested_agent.is_none() {
                if let Some(hint) = doctor::missing_provider_hint(provider) {
                    anyhow::bail!(hint);
                }
            }
            let permission_mode = permission_override.unwrap_or_else(|| {
                if requested_agent.is_some() {
                    PermissionMode::Default
                } else {
                    resolved.for_provider(provider).permission_mode
                }
            });
            if is_new {
                let guard = store.lock().unwrap();
                let persisted = guard.create_thread_with_id(
                    crate::store::NewThread {
                        title: thread.title.clone(),
                        cwd: thread.cwd.clone(),
                        provider_key: Some(thread.provider_key.clone()),
                        current_provider: thread.current_provider,
                        current_model: thread.current_model.clone(),
                    },
                    thread.id.clone(),
                )?;
                drop(guard);
                let _ = persisted;
                store
                    .lock()
                    .unwrap()
                    .set_thread_permission_mode(&thread.id, permission_mode)?;
            }
            if cli.effort.is_some() {
                store
                    .lock()
                    .unwrap()
                    .set_thread_effort(&thread.id, requested_effort.as_deref())?;
                thread.reasoning_effort = requested_effort.clone();
            }

            let tokio_runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let adapters = baton::runtime::build_adapters(&store, &home, &cwd);
            let interrupt_handles: Vec<(baton::types::ProviderKey, Arc<dyn Fn() + Send + Sync>)> =
                tokio_runtime.block_on(async {
                    let mut handles = Vec::new();
                    for adapter in &adapters {
                        let adapter = adapter.lock().await;
                        handles.push((adapter.id(), adapter.interrupt_handle()));
                    }
                    handles
                });

            let (engine_command_sender, engine_command_receiver) =
                tokio::sync::mpsc::unbounded_channel();
            let (engine_event_sender, engine_event_receiver) = std::sync::mpsc::channel();
            let (turn_event_sender, turn_event_receiver) = std::sync::mpsc::channel();

            let runtime_home = home.to_path_buf();
            let engine_store = store.clone();
            let engine_task = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                let _ = rt.block_on(run_engine(
                    engine_store,
                    EngineInput {
                        home: runtime_home,
                        adapters,
                        interrupt_handles,
                        steer_handles: Vec::new(),
                        command_receiver: engine_command_receiver,
                        engine_event_sender,
                        turn_event_sender,
                    },
                ));
            });

            let _ = engine_command_sender.send(EngineCommand::Submit {
                display_text: None,
                thread_id: thread.id.clone(),
                text: prompt,
                permission_mode,
                skip_handoff,
                handoff_declined: skip_handoff,
                expected_provider: requested_agent.clone(),
                retry: false,
                automatic: false,
                drain_queued: false,
                drain_id: None,
            });

            let mut stream = exec_events::TurnStreamState::default();
            let mut result_phase: Option<TurnPhase> = None;
            let mut result_error: Option<String> = None;
            let mut result_ok: Option<bool> = None;
            let mut timed_out = false;
            let machine = json || stream_json;
            let show_progress = std::io::stderr().is_terminal() && !machine;
            if stream_json {
                // The orchestration runner learns this worker's deep-dive
                // handle before the harness has produced any output.
                println!(
                    "{}",
                    serde_json::json!({ "type": "thread_started", "thread_id": thread.id })
                );
                let _ = std::io::stdout().flush();
            }
            let deadline = (timeout_secs > 0)
                .then(|| std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs));
            loop {
                if let Some(deadline) = deadline {
                    if std::time::Instant::now() > deadline {
                        timed_out = true;
                        let _ = engine_command_sender.send(EngineCommand::Interrupt {
                            thread_id: thread.id.clone(),
                        });
                        let settle = std::time::Instant::now() + std::time::Duration::from_secs(2);
                        while std::time::Instant::now() < settle {
                            match engine_event_receiver
                                .recv_timeout(std::time::Duration::from_millis(100))
                            {
                                Ok(EngineEvent::TurnFinished { .. }) => break,
                                Ok(_) => {}
                                Err(_) => {}
                            }
                        }
                        break;
                    }
                }
                while let Ok((event_thread, event)) = turn_event_receiver.try_recv() {
                    if event_thread != thread.id {
                        continue;
                    }
                    exec_events::apply_turn_event(&mut stream, &event);
                    if stream_json {
                        println!(
                            "{}",
                            serde_json::to_string(&exec_events::turn_event_json(
                                &event_thread,
                                &event
                            ))?
                        );
                        let _ = std::io::stdout().flush();
                    }
                    match &event {
                        TurnEvent::TextDelta { text } if !machine => {
                            if !text.is_empty() {
                                print!("{}", sanitize::sanitize_terminal_text(text));
                                let _ = std::io::stdout().flush();
                            }
                        }
                        TurnEvent::ToolStarted { tool, detail, .. } if show_progress => {
                            match detail {
                                Some(detail) => eprintln!("- {tool} {detail}"),
                                None => eprintln!("- {tool}"),
                            }
                        }
                        TurnEvent::ToolCompleted {
                            tool,
                            detail,
                            exit_code,
                            declined,
                            ..
                        } if show_progress => {
                            let marker = tool_progress_marker(*exit_code, *declined);
                            match detail {
                                Some(detail) => eprintln!("{marker} {tool} {detail}"),
                                None => eprintln!("{marker} {tool}"),
                            }
                        }
                        _ => {}
                    }
                }
                match engine_event_receiver.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(EngineEvent::TurnRejected { reason, .. }) => {
                        if !machine {
                            eprintln!("turn rejected: {reason}");
                        }
                        result_ok = Some(false);
                        result_error = Some(reason);
                        break;
                    }
                    Ok(EngineEvent::TurnFinished {
                        ok, error, phase, ..
                    }) => {
                        result_ok = Some(ok);
                        result_phase = Some(phase);
                        result_error = error.clone();
                        if !ok && !stream_json {
                            if let Some(error) = error {
                                let label = match phase {
                                    TurnPhase::Interrupted => "turn interrupted",
                                    TurnPhase::Unverified => "turn unverified",
                                    _ => "turn failed",
                                };
                                eprintln!("{label}: {error}");
                            }
                        }
                        break;
                    }
                    Ok(EngineEvent::Turn(event)) => {
                        exec_events::apply_turn_event(&mut stream, &event);
                    }
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            // An orchestration worker's follow-up turn ends with its Codex
            // thread archived again. Archive through the loaded engine
            // adapter before the engine shuts its Codex runtime down: the
            // Codex CLI cannot take the writer lock while that runtime lives.
            let mut worker_archived = false;
            if !timed_out {
                let worker_thread = {
                    let guard = store.lock().unwrap();
                    guard
                        .orchestration_task_for_thread(&thread.id)
                        .ok()
                        .flatten()
                        .is_some()
                        && orchestrate::codex_native_thread_id(&guard, &thread.id).is_some()
                };
                if worker_thread {
                    let _ = engine_command_sender.send(EngineCommand::ArchiveWorkerThread {
                        thread_id: thread.id.clone(),
                    });
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                    while std::time::Instant::now() < deadline {
                        {
                            let guard = store.lock().unwrap();
                            worker_archived = orchestrate::codex_worker_thread_is_archived(
                                &home, &guard, &thread.id,
                            );
                        }
                        if worker_archived {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                }
            }
            let _ = engine_command_sender.send(EngineCommand::Quit);
            let _ = engine_task.join();

            // Drain events that raced the terminal engine event, so the final
            // text is present and stream-json rows precede the result row.
            while let Ok((event_thread, event)) = turn_event_receiver.try_recv() {
                if event_thread != thread.id {
                    continue;
                }
                exec_events::apply_turn_event(&mut stream, &event);
                if stream_json {
                    println!(
                        "{}",
                        serde_json::to_string(&exec_events::turn_event_json(
                            &event_thread,
                            &event
                        ))?
                    );
                }
            }
            if stream_json {
                let _ = std::io::stdout().flush();
            }

            // A `-t` turn against an orchestration worker thread answers its
            // question (or records a failed follow-up) through the same path
            // the TUI uses, so `baton exec` can unblock a run.
            let worker_followup = match result_phase {
                Some(phase) => {
                    let guard = store.lock().unwrap();
                    match orchestrate::record_worker_followup(
                        &guard,
                        &home,
                        &thread.id,
                        result_ok.unwrap_or(false),
                        result_error.as_deref(),
                        phase,
                    ) {
                        Ok(outcome) => outcome,
                        Err(error) => {
                            if !machine {
                                eprintln!("worker follow-up update failed: {error}");
                            }
                            None
                        }
                    }
                }
                None => None,
            };

            let followup_review = if no_review {
                None
            } else {
                match &worker_followup {
                    Some(outcome)
                        if outcome.status == "completed"
                            && outcome.commit.is_some()
                            && outcome.error.is_none()
                            && outcome.question.is_none() =>
                    {
                        match open_store(cli.host_id.as_deref()).and_then(|review_store| {
                            orchestrate::auto_review_followup(
                                &review_store,
                                &home,
                                &cwd,
                                outcome,
                                permission_override,
                            )
                        }) {
                            Ok(review) => review,
                            Err(error) => {
                                if !machine {
                                    eprintln!("auto-review failed: {error}");
                                }
                                None
                            }
                        }
                    }
                    _ => None,
                }
            };

            // Providers that do not emit deltas only deliver final text here.
            // If deltas were streamed, do not print the same answer twice.
            if stream.streamed_text.is_empty() && !stream.final_text.is_empty() {
                if !machine {
                    println!("{}", sanitize::sanitize_terminal_text(&stream.final_text));
                }
                stream.saw_output = true;
            } else if !stream.streamed_text.is_empty() && !machine {
                println!();
            }
            if timed_out {
                let timeout_error = format!("exec timed out after {timeout_secs}s");
                let mut value = exec_events::result_json(&exec_events::ExecResult {
                    thread_id: &thread.id,
                    effort: requested_effort.as_deref(),
                    ok: false,
                    phase: "unverified",
                    error: Some(timeout_error.as_str()),
                    text: "",
                    worker_followup: None,
                    review: None,
                    plan: stream.plan.as_ref(),
                });
                if stream_json {
                    value["type"] = serde_json::json!("result");
                    println!("{}", serde_json::to_string(&value)?);
                } else if json {
                    println!("{}", serde_json::to_string_pretty(&value)?);
                } else {
                    eprintln!("{timeout_error}");
                }
                std::process::exit(1);
            }
            let result_ok = result_ok.unwrap_or(false);
            let machine_ok = if stream_json {
                result_ok && stream.saw_output
            } else {
                result_ok
            };
            let machine_error = if stream_json && result_ok && !stream.saw_output {
                Some("no output from provider".to_string())
            } else {
                result_error.clone()
            };
            if machine {
                let text = if stream.final_text.is_empty() {
                    stream.streamed_text.as_str()
                } else {
                    stream.final_text.as_str()
                };
                let mut value = exec_events::result_json(&exec_events::ExecResult {
                    thread_id: &thread.id,
                    effort: requested_effort.as_deref(),
                    ok: machine_ok,
                    phase: result_phase
                        .map(|phase| phase.as_str())
                        .unwrap_or("unverified"),
                    error: machine_error.as_deref(),
                    text,
                    worker_followup: worker_followup.as_ref(),
                    review: followup_review.as_ref(),
                    plan: stream.plan.as_ref(),
                });
                if stream_json {
                    value["type"] = serde_json::json!("result");
                    println!("{}", serde_json::to_string(&value)?);
                } else {
                    println!("{}", serde_json::to_string_pretty(&value)?);
                }
            } else if result_ok && !stream.saw_output {
                eprintln!("no output from provider");
            }
            if !machine {
                if let Some(review) = &followup_review {
                    eprintln!(
                        "auto-review: {} | {}",
                        review.status,
                        review.text.lines().next().unwrap_or("")
                    );
                }
                if let Some(outcome) = &worker_followup {
                    let run = &outcome.run_id[..8.min(outcome.run_id.len())];
                    let label = if outcome.question.is_some() {
                        "worker question recorded"
                    } else {
                        "worker follow-up recorded"
                    };
                    match (&outcome.error, &outcome.commit) {
                        // A follow-up that fails after a committed turn leaves
                        // the task untouched, so there is nothing to report.
                        (Some(_), Some(_)) => {}
                        (Some(error), None) => {
                            eprintln!("worker failure recorded in run {run} | {error}")
                        }
                        (None, Some(commit)) => eprintln!(
                            "{label} in run {run} | commit {}",
                            &commit[..8.min(commit.len())]
                        ),
                        (None, None) => eprintln!("{label} in run {run} | no file changes"),
                    }
                }
            }
            // A follow-up turn on an orchestration worker thread is the end
            // of a worker process too. The adapter above already archived it
            // while its Codex runtime lived; if that was refused, the Codex
            // CLI can now take the writer lock the disposed runtime released.
            if !worker_archived {
                let worker_thread = {
                    let guard = store.lock().unwrap();
                    guard
                        .orchestration_task_for_thread(&thread.id)
                        .ok()
                        .flatten()
                        .is_some()
                        && orchestrate::codex_native_thread_id(&guard, &thread.id).is_some()
                };
                if worker_thread {
                    orchestrate::archive_codex_worker_thread_briefly(
                        &home,
                        cli.host_id.as_deref(),
                        &thread.id,
                        std::time::Duration::from_secs(5),
                    );
                }
            }
            if !result_ok || !stream.saw_output {
                std::process::exit(1);
            }
            Ok(())
        }
        cli::Commands::Task {
            number,
            linear: linear_identifier,
            json,
        } => {
            if cli.mode.is_some() {
                anyhow::bail!("--mode applies to the interactive TUI; omit it for task");
            }
            if cli.thread.is_some() {
                anyhow::bail!("task creates a new worktree; omit --thread");
            }
            if let Some(identifier) = linear_identifier {
                let root =
                    worktree::repo_root(&cwd).context("a Linear task needs a git repository")?;
                let issue = linear::fetch_issue(&home, &identifier)?;
                if issue.is_settled() {
                    anyhow::bail!(
                        "Linear issue {} is {}; only open issues become tasks",
                        issue.identifier,
                        if issue.state_name.is_empty() {
                            issue.state_type.as_str()
                        } else {
                            issue.state_name.as_str()
                        }
                    );
                }
                let branch = format!("linear-{}", issue.identifier.to_ascii_lowercase());
                let worktree = tasks::create_branch_worktree(&home, &root, &branch)?;
                if !json {
                    let base = worktree.base_ref.chars().take(8).collect::<String>();
                    println!(
                        "task {} at {} on branch {} from {}",
                        issue.identifier,
                        worktree.path.display(),
                        worktree.branch,
                        base
                    );
                    println!("{}", issue.url);
                }
                let setup_root =
                    worktree::project_identity_root(&root).unwrap_or_else(|| root.clone());
                let setup = run_task_setup(&home, &setup_root, &worktree.path, json)?;
                if json {
                    let value = serde_json::json!({
                        "identifier": issue.identifier,
                        "title": issue.title,
                        "url": issue.url,
                        "repo": tasks::origin_url(&root),
                        "path": worktree.path.to_string_lossy(),
                        "branch": worktree.branch,
                        "base": worktree.base_ref,
                        "setup": setup.json,
                    });
                    println!("{}", serde_json::to_string_pretty(&value)?);
                }
                if setup.failed {
                    anyhow::bail!("task setup failed");
                }
                return Ok(());
            }
            let number = number.context("task needs an issue number or --linear <identifier>")?;
            let plan = tasks::plan_task(&cwd, number)?;
            let worktree = tasks::create_worktree(&home, &plan)?;
            if !json {
                let base = worktree.base_ref.chars().take(8).collect::<String>();
                println!(
                    "task #{} at {} on branch {} from {}",
                    plan.issue.number,
                    worktree.path.display(),
                    worktree.branch,
                    base
                );
                println!("{}", plan.issue.url);
            }
            let setup_root =
                worktree::project_identity_root(&plan.root).unwrap_or_else(|| plan.root.clone());
            let setup = run_task_setup(&home, &setup_root, &worktree.path, json)?;
            if json {
                let value = serde_json::json!({
                    "number": plan.issue.number,
                    "title": plan.issue.title,
                    "url": plan.issue.url,
                    "repo": plan.repo,
                    "path": worktree.path.to_string_lossy(),
                    "branch": worktree.branch,
                    "base": worktree.base_ref,
                    "setup": setup.json,
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            }
            if setup.failed {
                anyhow::bail!("task setup failed");
            }
            Ok(())
        }
        cli::Commands::Spawn {
            prompt,
            ssh: _,
            json,
        } => {
            if cli.mode.is_some() {
                anyhow::bail!("--mode applies to the interactive TUI; omit it for spawn");
            }
            if cli.thread.is_some() {
                anyhow::bail!("spawn creates a new worker thread; omit --thread");
            }
            let prompt = prompt.join(" ");
            if prompt.trim().is_empty() {
                anyhow::bail!("usage: baton spawn [options] <task>");
            }
            let provider = cli
                .provider
                .as_deref()
                .and_then(ProviderId::parse)
                .unwrap_or_else(|| default_provider_from_configs(&home, &cwd));
            if let Some(hint) = doctor::missing_provider_hint(provider) {
                anyhow::bail!(hint);
            }
            worktree::repo_root(&cwd).map_err(|_| {
                anyhow::anyhow!(
                    "spawn needs a git repository; run it inside one or use `baton exec`"
                )
            })?;
            let resolved = resolve_config(&home, &cwd);
            let explicit_model = cli.model.clone();
            let coordinator_model = explicit_model
                .clone()
                .unwrap_or_else(|| resolved.for_provider(provider).model.clone());
            if requested_effort.is_some() && !provider.supports_effort() {
                anyhow::bail!(
                    "{provider} does not support --effort; use a harness that advertises one"
                );
            }
            let permission_mode = permission_override
                .unwrap_or_else(|| resolved.for_provider(provider).permission_mode);
            let plan = orchestrate::single_task_plan(
                &prompt,
                provider,
                explicit_model,
                requested_effort.clone(),
            );
            std::fs::create_dir_all(&home)?;
            let plan_path = home.join(format!("spawn-{}.json", uuid::Uuid::new_v4()));
            std::fs::write(&plan_path, serde_json::to_string(&plan)?)?;
            let store = open_store(None)?;
            let result = orchestrate::run(
                &prompt,
                &cwd,
                &home,
                orchestrate::RunOptions {
                    coordinator_provider: provider,
                    coordinator_model: &coordinator_model,
                    max_tasks: 1,
                    plan_path: Some(&plan_path),
                    permission_mode,
                },
                &store,
            );
            let _ = std::fs::remove_file(&plan_path);
            let report = result?;
            let Some(task) = report.tasks.into_iter().next() else {
                anyhow::bail!("spawn produced no task");
            };
            let question = task.text.as_deref().and_then(orchestrate::worker_question);
            let ok = matches!(task.status.as_str(), "completed" | "needs_input");
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "run_id": report.run_id,
                        "task_id": task.id,
                        "thread_id": task.thread_id,
                        "status": task.status,
                        "provider": task.provider.as_str(),
                        "model": task.model,
                        "worktree": task.worktree.as_ref().map(|worktree| worktree.path.display().to_string()),
                        "branch": task.worktree.as_ref().map(|worktree| worktree.branch.clone()),
                        "commit": task.commit,
                        "text": task.text,
                        "question": question,
                        "error": task.error,
                    }))?
                );
            } else {
                println!(
                    "spawned {}/{} | run {} | {}",
                    task.provider,
                    task.model,
                    &report.run_id[..8.min(report.run_id.len())],
                    task.status
                );
                if let Some(worktree) = &task.worktree {
                    println!("worktree: {}", worktree.path.display());
                }
                if let Some(commit) = &task.commit {
                    println!("commit: {}", &commit[..8.min(commit.len())]);
                }
                if let Some(text) = &task.text {
                    if !text.is_empty() {
                        println!("{text}");
                    }
                }
                if let Some(question) = &question {
                    println!("question: {question}");
                }
                if let Some(error) = &task.error {
                    println!("error: {error}");
                }
            }
            if !ok {
                std::process::exit(1);
            }
            Ok(())
        }
        cli::Commands::Update => {
            let exe = std::env::current_exe()?;
            if let Some(feed) = policy.as_ref().and_then(|policy| policy.update_feed_url()) {
                let outcome = baton::updater::update_from_feed(feed, &exe)?;
                println!("{outcome}");
                return Ok(());
            }
            println!("updating baton...");
            let home = dirs::home_dir()
                .ok_or_else(|| anyhow::anyhow!("cannot find the OS home directory"))?;
            run_update(&exe, &home, &cwd)
        }
        cli::Commands::Bench {
            target,
            json,
            repeat,
        } => run_bench(&home, started, &target, json, repeat),
        cli::Commands::Chat { ssh: None } => run_chat(
            cli,
            &home,
            &cwd,
            permission_override,
            policy,
            cli_prompt,
            requested_effort,
        ),
        cli::Commands::Chat { ssh: Some(_) } => {
            unreachable!("chat --ssh is handled before the local store")
        }
        cli::Commands::Serve { stdio, socket } => {
            run_serve(&home, stdio, socket.as_deref(), policy.as_ref())
        }
        cli::Commands::NativeHost { socket } => {
            baton::native_host::run(&home, socket.as_deref().map(Path::new))
        }
        cli::Commands::Attach {
            url,
            json,
            thread,
            threads,
            trust,
            request_trust,
            retry,
            messages,
            after,
            limit,
            follow,
            submit,
            approvals,
            respond,
            choice,
            questions,
            answer,
            answers,
            queue,
            delete_queue,
            idempotency_key,
        } => run_attach(
            &home,
            url,
            json,
            thread,
            threads,
            trust,
            request_trust,
            retry,
            messages,
            after,
            limit,
            follow,
            submit,
            approvals,
            respond,
            choice,
            questions,
            answer,
            answers,
            queue,
            delete_queue,
            idempotency_key,
        ),
        cli::Commands::Host { command } => run_host(&home, command),
        cli::Commands::Grant { command } => run_grant(&home, command),
        cli::Commands::Audit { command } => run_audit(command),
        cli::Commands::Runs { command } => run_runs(command, &cwd),
        cli::Commands::Mcp {
            http,
            token_file,
            token_keychain,
            token_registry,
            oauth_issuer,
            oauth_resource,
            trusted_overlay,
            tls_cert,
            tls_key,
            read_only,
            allow_tool,
            scope,
            allow_project,
            max_starts_per_day,
        } => {
            // A live serve host owns the store. The MCP server still starts,
            // read-only, and names the owner so a hosted turn keeps its tools.
            let (store, client_refusal) = claim::open_tui_store(&paths::baton_db_path())?;
            let permission_mode = capped_permission_mode(
                policy.as_ref(),
                permission_override.unwrap_or(PermissionMode::Default),
            );
            let mut server = mcp::McpServer::new(store, home.clone(), cwd.clone())
                .with_permission_mode(permission_mode)
                .with_max_starts_per_day(max_starts_per_day)
                .with_scope(scope.into_iter().max())
                .with_allowed_projects(mcp::canonical_projects(allow_project)?);
            if let Some(refusal) = client_refusal {
                let notice = format!(
                    "The store is owned by the live host pid {} (started {}), so this server is read-only. Use baton attach against the host for mutations.",
                    refusal.owner_pid, refusal.owner_start
                );
                server = server.read_only().with_client_notice(notice);
            }
            if read_only {
                server = server.read_only();
            }
            if !allow_tool.is_empty() {
                let known = mcp::known_tool_names();
                for tool in &allow_tool {
                    if !known.iter().any(|name| name == tool) {
                        anyhow::bail!("unknown MCP tool {tool}; known tools: {}", known.join(", "));
                    }
                }
                server = server.with_allowed_tools(allow_tool);
            }
            match http {
                Some(addr) => {
                    let auth = if !oauth_issuer.is_empty() {
                        let resource = oauth_resource.ok_or_else(|| {
                            anyhow::anyhow!("--oauth-issuer needs --oauth-resource")
                        })?;
                        mcp::HttpAuth::OAuth {
                            issuers: oauth_issuer,
                            resource,
                        }
                    } else if let Some(path) = token_registry {
                        mcp::HttpAuth::Registry(path)
                    } else {
                        let token_source = match (token_file, token_keychain) {
                            (Some(path), None) => mcp::TokenSource::File(path),
                            (None, Some(account)) => {
                                let keychain = keychain::Keychain::system().ok_or_else(|| {
                                    anyhow::anyhow!("no OS keychain is available; use --token-file")
                                })?;
                                mcp::TokenSource::Keychain { keychain, account }
                            }
                            _ => anyhow::bail!(
                                "--http needs --token-file, --token-keychain, or --token-registry"
                            ),
                        };
                        mcp::HttpAuth::Single(token_source)
                    };
                    mcp::run_http(
                        server,
                        &addr,
                        auth,
                        trusted_overlay,
                        tls_cert.as_deref().zip(tls_key.as_deref()),
                    )
                }
                None => mcp::run_stdio(server),
            }
        }
        cli::Commands::Project { command } => run_project(command, &cwd, &home),
        cli::Commands::Projects { json, limit } => {
            let store = open_store(None)?;
            let projects = baton::projects::list(&store, limit)?;
            if json {
                let values = projects
                    .iter()
                    .map(|project| {
                        let (config, setup_commands, teardown_commands, config_sha256) =
                            match &project.config {
                                baton::projects::ProjectConfigSummary::Ready {
                                    commands,
                                    teardown,
                                    sha256,
                                } => (
                                    "ready",
                                    Some(*commands),
                                    Some(*teardown),
                                    Some(sha256.clone()),
                                ),
                                baton::projects::ProjectConfigSummary::Missing => {
                                    ("missing", None, None, None)
                                }
                                baton::projects::ProjectConfigSummary::Invalid => {
                                    ("invalid", None, None, None)
                                }
                            };
                        serde_json::json!({
                            "path": project.root,
                            "name": project.name,
                            "threads": project.threads,
                            "last_active": project.last_active,
                            "latest_thread": project.latest_thread,
                            "latest_title": project.latest_title,
                            "config": config,
                            "trusted": project.trusted,
                            "missing": project.missing,
                            "setup_commands": setup_commands,
                            "teardown_commands": teardown_commands,
                            "config_sha256": config_sha256,
                        })
                    })
                    .collect::<Vec<_>>();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "projects": values,
                    }))?
                );
                return Ok(());
            }
            if projects.is_empty() {
                println!("no projects yet. Run baton in a directory to start one.");
                return Ok(());
            }
            for project in projects {
                let name = baton::sanitize::sanitize_single_line(&project.name);
                let root = baton::sanitize::sanitize_single_line(&project.root);
                let title: String = project
                    .latest_title
                    .as_deref()
                    .unwrap_or("no thread yet")
                    .chars()
                    .take(40)
                    .collect();
                let trust = match &project.config {
                    baton::projects::ProjectConfigSummary::Ready { .. } => {
                        if project.trusted {
                            "trusted"
                        } else {
                            "untrusted"
                        }
                    }
                    baton::projects::ProjectConfigSummary::Missing => "no setup config",
                    baton::projects::ProjectConfigSummary::Invalid => "invalid setup config",
                };
                let missing = if project.missing { "  missing" } else { "" };
                println!(
                    "{name:<24} {:>3} threads  {}  {title}  {trust}{missing}  {root}",
                    project.threads,
                    baton::schedule::local_stamp(&project.last_active)
                );
            }
            Ok(())
        }
        cli::Commands::Threads { json, all } => {
            let store = open_store(None)?;
            let threads = if all {
                store.list_threads_for_path_display_all(&cwd)?
            } else {
                store.list_threads_for_path_display(&cwd)?
            };
            let provider_config =
                |thread: &baton::store::ThreadRow| -> Result<config::EffectiveProviderConfig> {
                    let pin =
                        store.thread_effective_profile(&thread.id, thread.current_provider)?;
                    Ok(config::resolve_provider_config_pinned(
                        thread.current_provider,
                        &home,
                        Path::new(&thread.cwd),
                        None,
                        None,
                        None,
                        pin.as_deref(),
                    ))
                };
            if threads.is_empty() {
                println!("no threads in this directory yet. Run baton to start one.");
                return Ok(());
            }
            if json {
                let mut values = Vec::new();
                for thread in &threads {
                    let provider_config = provider_config(thread)?;
                    let model = thread
                        .current_model
                        .clone()
                        .unwrap_or_else(|| provider_config.model.clone());
                    let turn_records = store.list_turn_records(&thread.id)?;
                    let turn_count = turn_records.len();
                    let latest = turn_records.last();
                    let latest_phase = latest.map(|turn| turn.phase);
                    let open_turn = latest_phase
                        .map(|phase| !phase.is_terminal())
                        .unwrap_or(false);
                    let phase = latest_phase
                        .map(|phase| phase.as_str().to_string())
                        .unwrap_or_else(|| "idle".to_string());
                    let last_error = latest.and_then(|turn| turn.error.clone());
                    let provider_turn_id = latest.and_then(|turn| turn.provider_turn_id.clone());
                    let started_at = latest.map(|turn| turn.started_at.clone());
                    let ended_at = latest.and_then(|turn| turn.ended_at.clone());
                    let queued = store.list_queued_messages(&thread.id)?;
                    values.push(serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": thread.id,
                        "title": thread.title,
                        "provider": thread.provider_key.as_str(),
                        "provider_key": thread.provider_key.as_str(),
                        "profile": provider_config.profile,
                        "model": model,
                        "reasoning_effort": thread.reasoning_effort,
                        "session_mode": thread.session_mode.as_str(),
                        "permission_mode": thread.permission_mode.as_str(),
                        "pinned": thread.pinned,
                        "pin_order_key": thread.pin_order_key,
                        "snoozed_until": thread.snoozed_until,
                        "archived_at": thread.archived_at,
                        "goal": thread.goal,
                        "goal_paused": thread.goal_paused,
                        "goal_status": thread.goal_status.as_str(),
                        "goal_checks": thread.goal_checks,
                        "goal_last_check": thread.goal_last_check,
                        "phase": phase,
                        "turn_count": turn_count,
                        "provider_turn_id": provider_turn_id,
                        "started_at": started_at,
                        "ended_at": ended_at,
                        "last_error": last_error,
                        "open_turn": open_turn,
                        "stale_hint": if open_turn { Some(status::STALE_HINT) } else { None },
                        "queue_count": queued.len(),
                        "queue": queued,
                    }));
                }
                println!("{}", serde_json::to_string_pretty(&values)?);
                return Ok(());
            }
            let mut has_open = false;
            for thread in threads {
                let provider_config = provider_config(&thread)?;
                let model = thread
                    .current_model
                    .clone()
                    .unwrap_or_else(|| provider_config.model.clone());
                let profile_label = provider_config
                    .profile
                    .as_deref()
                    .map(|name| format!("  profile:{name}"))
                    .unwrap_or_default();
                let turns = store.list_turn_records(&thread.id)?;
                let turn_count = turns.len();
                let latest_phase = turns.into_iter().last().map(|turn| turn.phase);
                if latest_phase
                    .map(|phase| !phase.is_terminal())
                    .unwrap_or(false)
                {
                    has_open = true;
                }
                let phase = latest_phase
                    .map(|phase| phase.as_str().to_string())
                    .unwrap_or_else(|| "idle".to_string());
                let queued = store.list_queued_messages(&thread.id)?.len();
                println!(
                    "{}{}  {}/{}{}{}  session:{}  {}  turns:{}  queue:{}  {}{}",
                    if thread.pinned { "* " } else { "" },
                    &thread.id[..8],
                    thread.provider_key,
                    model,
                    thread
                        .reasoning_effort
                        .as_deref()
                        .map(|effort| format!("@{effort}"))
                        .unwrap_or_default(),
                    profile_label,
                    thread.session_mode,
                    phase,
                    turn_count,
                    queued,
                    thread.title,
                    if thread.archived_at.is_some() {
                        "  [archived]"
                    } else {
                        ""
                    }
                );
            }
            if has_open {
                println!(
                    "note: one or more turns are open; use `baton status <id>` to inspect them"
                );
            }
            Ok(())
        }
        cli::Commands::Inbox { json } => {
            let store = open_store(None)?;
            let items = inbox::items(&store)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
                return Ok(());
            }
            if items.is_empty() {
                println!("inbox is empty");
                return Ok(());
            }
            for item in items {
                let id: String = item.thread_id.chars().take(8).collect();
                println!(
                    "{id}  {}  [{}]  {}  {}",
                    item.title,
                    item.status,
                    item.reasons.join(" | "),
                    item.updated_at
                );
            }
            Ok(())
        }
        cli::Commands::Completions { shell } => {
            let mut command = cli::Cli::command();
            let mut output = Vec::new();
            clap_complete::generate(shell, &mut command, "baton", &mut output);
            if let Err(error) = std::io::stdout().write_all(&output) {
                if error.kind() == std::io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(error.into());
            }
            Ok(())
        }
        cli::Commands::New { title } => {
            let store = open_store(None)?;
            let provider = cli
                .provider
                .as_deref()
                .and_then(ProviderId::parse)
                .unwrap_or_else(|| default_provider_from_configs(&home, &cwd));
            match baton::profile_cooldown::advance(&home, &store, provider) {
                Ok(baton::profile_cooldown::Advance::NotNeeded) => {}
                Ok(baton::profile_cooldown::Advance::Moved { from, to, reason }) => {
                    let cause = match reason {
                        baton::profile_cooldown::MoveReason::Cooling => "cooling",
                        baton::profile_cooldown::MoveReason::SignedOut => "signed out",
                    };
                    println!("{provider} profile {from} {cause}; using {to} for new threads")
                }
                Ok(baton::profile_cooldown::Advance::AllUnusable { active }) => {
                    println!("every {provider} profile is cooling or signed out; keeping {active}")
                }
                Err(error) => eprintln!("cannot switch profile: {error}"),
            }
            let resolved = resolve_config(&home, &cwd);
            let model = cli
                .model
                .clone()
                .or_else(|| Some(resolved.for_provider(provider).model.clone()));
            if requested_effort.is_some() && !provider.supports_effort() {
                anyhow::bail!(
                    "{provider} does not support --effort; use a harness that advertises one"
                );
            }
            let thread_title = if title.is_empty() {
                "New thread".to_string()
            } else {
                title.join(" ")
            };
            let session_mode = match cli.mode.as_deref() {
                Some(value) => SessionMode::parse(value).ok_or_else(|| {
                    anyhow::anyhow!("unknown mode \"{value}\"; use single or orchestrate")
                })?,
                None => default_session_mode(home.as_path(), policy.as_ref()),
            };
            let mut thread = store.create_thread_with_mode(
                NewThread {
                    title: thread_title,
                    cwd: cwd.to_string_lossy().to_string(),
                    provider_key: None,
                    current_provider: provider,
                    current_model: cli.model.clone(),
                },
                session_mode,
            )?;
            let initial_permission = permission_override
                .unwrap_or_else(|| resolved.for_provider(provider).permission_mode);
            store.set_thread_permission_mode(&thread.id, initial_permission)?;
            thread.permission_mode = initial_permission;
            if let Some(effort) = requested_effort.as_deref() {
                store.set_thread_effort(&thread.id, Some(effort))?;
                thread.reasoning_effort = Some(effort.to_string());
            }
            println!(
                "created thread {} ({}/{}{}) session {} mode {}",
                &thread.id[..8],
                provider,
                model.unwrap_or_default(),
                thread
                    .reasoning_effort
                    .as_deref()
                    .map(|effort| format!("@{effort}"))
                    .unwrap_or_default(),
                thread.session_mode,
                thread.permission_mode
            );
            Ok(())
        }
        cli::Commands::Fork {
            title,
            turn,
            native,
            json,
        } => {
            let store = open_store(None)?;
            let source = match cli.thread.as_deref() {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no threads in this directory yet"))?,
            };
            let mut transcript_turn = turn;
            let mut transcript_cutoff = None;
            if native {
                if transcript_turn.is_none() {
                    let cutoff = store.latest_fork_cutoff(&source.id)?;
                    transcript_turn = Some(cutoff.turn);
                    transcript_cutoff = Some(cutoff);
                }
                if source.current_provider == ProviderId::OpenCode {
                    let last_message_turn = store.next_turn_number(&source.id)? - 1;
                    if transcript_turn.unwrap_or(0) < last_message_turn {
                        anyhow::bail!(
                            "{} native fork keeps the whole session, but the source has messages after turn {}; omit --native to fork a transcript",
                            source.current_provider,
                            transcript_turn.unwrap_or(0)
                        );
                    }
                }
            }
            let title = if title.is_empty() {
                match turn {
                    Some(turn) => format!("{} (fork at turn {turn})", source.title),
                    None => format!("{} (fork)", source.title),
                }
            } else {
                title.join(" ")
            };
            let mut native_session = None;
            if native {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let recorder_store = Arc::new(Mutex::new(open_store(None)?));
                let recorder = process::ProcessRecorder::new(recorder_store, source.cwd.clone());
                let scope = match turn {
                    Some(turn) => provider_runtime::NativeForkScope::Through(turn),
                    None => match (source.current_provider, transcript_cutoff.as_ref()) {
                        (ProviderId::Codex, Some(cutoff)) => {
                            provider_runtime::NativeForkScope::Latest {
                                cutoff: cutoff.turn,
                                identity: cutoff.identity.as_str(),
                            }
                        }
                        _ => provider_runtime::NativeForkScope::Whole,
                    },
                };
                native_session = runtime.block_on(provider_runtime::fork_native_session(
                    &store, &home, &source, scope, recorder,
                ))?;
                if native_session.is_none() {
                    anyhow::bail!(
                        "{} did not return a native fork id",
                        source.current_provider
                    );
                }
            }
            let forked = if native {
                let cutoff = match (turn, transcript_cutoff.as_ref()) {
                    (Some(turn), _) => store::NativeForkCutoff::Turn(turn),
                    (None, Some(cutoff)) => store::NativeForkCutoff::Resolved(cutoff),
                    (None, None) => {
                        anyhow::bail!("native fork cutoff was not resolved");
                    }
                };
                let result = store.fork_native_thread_at_cutoff(
                    &source.id,
                    &title,
                    cutoff,
                    source.current_provider == ProviderId::OpenCode,
                );
                match result {
                    Ok(thread) => thread,
                    Err(error) => {
                        if let Some(fork) = native_session.as_ref() {
                            anyhow::bail!(
                                "{} native fork {} was created, but the transcript fork failed: {error}",
                                fork.provider,
                                fork.native_session_id
                            );
                        }
                        return Err(error);
                    }
                }
            } else if turn.is_some() {
                store.fork_thread_through_turn(&source.id, &title, turn)?
            } else {
                let (forked, cutoff) = store.fork_thread_from_last_reply(&source.id, &title)?;
                transcript_turn = Some(cutoff);
                forked
            };
            if let Some(fork) = native_session.as_ref() {
                provider_runtime::copy_provider_session_binding(&store, &forked.id, fork)?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "source_thread_id": source.id,
                        "through_turn": transcript_turn,
                        "thread_id": forked.id,
                        "title": forked.title,
                        "cwd": forked.cwd,
                        "provider": forked.provider_key.as_str(),
                        "model": forked.current_model,
                        "native": native,
                        "native_session_provider": native_session
                            .as_ref()
                            .map(|fork| fork.provider.as_str()),
                        "native_session_id": native_session
                            .as_ref()
                            .map(|fork| fork.native_session_id.as_str()),
                    }))?
                );
            } else {
                println!(
                    "forked {} -> {}{} ({}/{}){}",
                    &source.id[..8.min(source.id.len())],
                    &forked.id[..8.min(forked.id.len())],
                    transcript_turn
                        .map(|turn| format!(" through turn {turn}"))
                        .unwrap_or_default(),
                    forked.provider_key,
                    forked.current_model.as_deref().unwrap_or("default"),
                    if native_session.is_some() {
                        " native"
                    } else {
                        ""
                    },
                );
            }
            Ok(())
        }
        cli::Commands::Orchestrate {
            goal,
            max_tasks,
            plan_file,
            run_id,
            plan_only,
            list,
            all,
            run,
            archive,
            review,
            integrate,
            open_prs,
            tasks,
            progress,
            stream_json,
            json,
        } => {
            if stream_json
                && (list
                    || run.is_some()
                    || archive.is_some()
                    || review.is_some()
                    || integrate.is_some()
                    || open_prs.is_some()
                    || plan_only)
            {
                anyhow::bail!(
                    "--stream-json applies to starting a run; use --json for inspection commands"
                );
            }
            if cli.provider.is_some() || cli.model.is_some() || cli.effort.is_some() {
                anyhow::bail!(
                    "orchestrate uses role settings; set provider, model, and effort in roles.json instead of --provider, --model, or --effort"
                );
            }
            let store = open_store(None)?;
            if list {
                let runs = orchestrate::run_rows(&store, 20)?
                    .into_iter()
                    .filter(|run| all || run.archived_at.is_none())
                    .collect::<Vec<_>>();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": orchestrate::SCHEMA_VERSION,
                            "runs": runs.iter().map(|run| serde_json::json!({
                                "run_id": run.id,
                                "goal": run.goal,
                                "status": run.status,
                                "coordinator_provider": run.coordinator_provider.as_str(),
                                "coordinator_model": run.coordinator_model,
                                "summary": run.summary,
                                "dirty_source": run.dirty_source,
                                "worker_baseline": if run.dirty_source { "source snapshot" } else { "HEAD" },
                                "archived_at": run.archived_at,
                                "created_at": run.created_at,
                                "finished_at": run.finished_at,
                            })).collect::<Vec<_>>(),
                        }))?
                    );
                } else if runs.is_empty() {
                    println!("no orchestration runs yet");
                } else {
                    for run in runs {
                        println!(
                            "{}  {:<9}  {}/{}  {}{}",
                            &run.id[..8.min(run.id.len())],
                            run.status,
                            run.coordinator_provider,
                            run.coordinator_model,
                            run.summary.unwrap_or_else(|| run.goal.clone()),
                            if run.archived_at.is_some() {
                                " (archived)"
                            } else {
                                ""
                            }
                        );
                    }
                }
                return Ok(());
            }
            if let Some(run_id) = run {
                let run_id = orchestrate::resolve_run_id(&store, &run_id)?;
                let report = orchestrate::report_from_rows(&store, &cwd, &run_id)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&orchestrate::to_json(&report))?
                    );
                } else {
                    println!("run {}  {}", &run_id[..8.min(run_id.len())], report.status);
                    println!("goal: {}", report.goal);
                    if let Some(summary) = report.summary.as_deref() {
                        println!("summary: {summary}");
                    }
                    if report.tasks.is_empty() {
                        println!("no tasks for run {run_id}");
                    } else {
                        for task in &report.tasks {
                            println!(
                                "{}  {:<9}  {}/{}  {}",
                                task.id, task.status, task.provider, task.model, task.title
                            );
                            if let Some(worktree) = &task.worktree {
                                println!("  worktree: {}", worktree.path.display());
                            }
                            if let Some(commit) = &task.commit {
                                println!("  commit: {}", &commit[..8.min(commit.len())]);
                            }
                            if let Some(merged_at) = &task.merged_at {
                                println!("  merged: {merged_at}");
                            }
                            if let Some(pr_url) = &task.pr_url {
                                println!("  pr: {pr_url}");
                            }
                            if let Some(error) = &task.error {
                                println!("  error: {error}");
                            }
                            if let Some(question) =
                                task.text.as_deref().and_then(orchestrate::worker_question)
                            {
                                println!("  question: {question}");
                            }
                        }
                    }
                }
                return Ok(());
            }
            if let Some(run_id) = archive {
                let run_id = orchestrate::archive(&store, &run_id)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": orchestrate::SCHEMA_VERSION,
                            "run_id": run_id,
                            "archived": true,
                            "worktrees_remain": true,
                        }))?
                    );
                } else {
                    println!(
                        "archived {}; worktrees remain, use `baton worktrees --clean --run {}`",
                        &run_id[..8.min(run_id.len())],
                        &run_id[..8.min(run_id.len())]
                    );
                }
                return Ok(());
            }
            if let Some(run_id) = open_prs {
                let report = orchestrate::open_prs(&store, &cwd, &run_id, &tasks)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&orchestrate::ship_to_json(&report))?
                    );
                } else {
                    println!("{}", orchestrate::render_ship(&report));
                }
                if !report.failed.is_empty() {
                    std::process::exit(1);
                }
                return Ok(());
            }
            if let Some(run_id) = review {
                let report = orchestrate::review_run(
                    &store,
                    &home,
                    &cwd,
                    &run_id,
                    &tasks,
                    permission_override,
                )?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&orchestrate::to_json(&report))?
                    );
                } else {
                    println!("{}", orchestrate::render(&report));
                }
                if report
                    .tasks
                    .iter()
                    .any(|task| task.review_status.as_deref() == Some(orchestrate::REVIEW_FAILED))
                {
                    std::process::exit(1);
                }
                return Ok(());
            }
            if let Some(run_id) = integrate {
                let report = orchestrate::integrate(&store, &cwd, &run_id, &tasks)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&orchestrate::integrate_to_json(&report))?
                    );
                } else {
                    println!("{}", orchestrate::render_integrate(&report));
                }
                if report.conflict.is_some() {
                    std::process::exit(1);
                }
                return Ok(());
            }
            let goal = goal.join(" ");
            if goal.trim().is_empty() {
                anyhow::bail!(
                    "usage: baton orchestrate [--plan-only] <goal> | --list [--all] | --run <id> | --archive <run-id> | --review <run-id> | --integrate <run-id> | --open-prs <run-id>"
                );
            }
            let resolved = resolve_config(&home, &cwd);
            let plan_path = plan_file.map(PathBuf::from);
            let coordinator_role = orchestrate::coordinator_role_for(&goal, plan_path.as_deref());
            let planner = roles::load(&home)?.get(coordinator_role).clone();
            let provider = planner.provider;
            let model = orchestrate::role_model(&planner, &home);
            if plan_only {
                let plan = orchestrate::plan(
                    &goal,
                    &cwd,
                    &home,
                    provider,
                    max_tasks,
                    plan_path.as_deref(),
                    permission_mode,
                    None,
                )?;
                let dirty_source = worktree::repo_root(&cwd)
                    .ok()
                    .and_then(|root| worktree::is_dirty(&root).ok())
                    .unwrap_or(false);
                if json {
                    let tasks = plan
                        .tasks
                        .iter()
                        .map(|task| {
                            let task_provider = ProviderId::parse(task.provider.trim())
                                .unwrap_or(ProviderId::Codex);
                            let effective_model = task.model.clone().unwrap_or_else(|| {
                                resolved.for_provider(task_provider).model.clone()
                            });
                            serde_json::json!({
                                "title": task.title,
                                "provider": task_provider.as_str(),
                                "model": effective_model,
                                "model_override": task.model.is_some(),
                                "effort": task.effort,
                                "effort_override": task.effort.is_some(),
                                "prompt": task.prompt,
                            })
                        })
                        .collect::<Vec<_>>();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": orchestrate::SCHEMA_VERSION,
                            "plan_only": true,
                            "goal": goal,
                            "coordinator": {
                                "provider": provider.as_str(),
                                "model": model,
                            },
                            "dirty_source": dirty_source,
                            "worker_baseline": if dirty_source { "source snapshot" } else { "HEAD" },
                            "summary": plan.summary,
                            "reply": plan.reply,
                            "tasks": tasks,
                        }))?
                    );
                } else {
                    println!("plan | {} worker(s)", plan.tasks.len());
                    println!("goal: {goal}");
                    println!("coordinator: {provider}/{model}");
                    println!(
                        "source: {}{}",
                        cwd.display(),
                        if dirty_source {
                            " (dirty; workers will receive a snapshot)"
                        } else {
                            ""
                        }
                    );
                    if let Some(summary) = &plan.summary {
                        println!("summary: {summary}");
                    }
                    if let Some(reply) = &plan.reply {
                        println!("reply: {reply}");
                    }
                    for (index, task) in plan.tasks.iter().enumerate() {
                        let task_provider =
                            ProviderId::parse(task.provider.trim()).unwrap_or(ProviderId::Codex);
                        let effective_model = task
                            .model
                            .clone()
                            .unwrap_or_else(|| resolved.for_provider(task_provider).model.clone());
                        println!(
                            "  [{}] {} | {}/{}{}",
                            index + 1,
                            task.title,
                            task_provider,
                            effective_model,
                            task.effort
                                .as_deref()
                                .map(|effort| format!("@{effort}"))
                                .unwrap_or_default()
                        );
                        if let Some(first) = task.prompt.lines().next() {
                            println!("      {first}");
                        }
                    }
                }
                return Ok(());
            }
            let report = if stream_json {
                let sink = |event: orchestrate::OrchestrationProgress| {
                    if let Ok(line) = serde_json::to_string(&orchestrate::progress_json(&event)) {
                        println!("{line}");
                        let _ = std::io::stdout().flush();
                    }
                };
                orchestrate::run_with_progress_and_context(
                    &goal,
                    &cwd,
                    &home,
                    provider,
                    &model,
                    max_tasks,
                    plan_path.as_deref(),
                    &store,
                    permission_mode,
                    Some(&sink as &orchestrate::ProgressFn<'_>),
                    None,
                    None,
                    run_id.as_deref(),
                )?
            } else if progress {
                let sink = |event: orchestrate::OrchestrationProgress| {
                    let line = orchestrate::render_progress(&event);
                    if !line.is_empty() {
                        eprintln!("{line}");
                    }
                };
                orchestrate::run_with_progress_and_context(
                    &goal,
                    &cwd,
                    &home,
                    provider,
                    &model,
                    max_tasks,
                    plan_path.as_deref(),
                    &store,
                    permission_mode,
                    Some(&sink as &orchestrate::ProgressFn<'_>),
                    None,
                    None,
                    run_id.as_deref(),
                )?
            } else {
                orchestrate::run_with_progress_and_context(
                    &goal,
                    &cwd,
                    &home,
                    provider,
                    &model,
                    max_tasks,
                    plan_path.as_deref(),
                    &store,
                    permission_mode,
                    None,
                    None,
                    None,
                    run_id.as_deref(),
                )?
            };
            if stream_json {
                let mut value = orchestrate::to_json(&report);
                value["type"] = serde_json::json!("result");
                println!("{}", serde_json::to_string(&value)?);
            } else if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&orchestrate::to_json(&report))?
                );
            } else {
                println!("{}", orchestrate::render(&report));
            }
            if report.status == "cancelled" {
                std::process::exit(130);
            }
            if report.status == "failed" {
                std::process::exit(1);
            }
            Ok(())
        }
        cli::Commands::Worktrees {
            command,
            restore,
            clean,
            force,
            run,
            json,
            ssh: _,
        } => {
            if let Some(folder) = restore {
                let outcome = worktree::restore_task_folder(&folder)?;
                let record = worktree::read_task_folder(&folder)
                    .transpose()?
                    .ok_or_else(|| anyhow::anyhow!("not a task folder: {}", folder.display()))?;
                let restored = worktree::record_with_restored(&record, &outcome.restored);
                let (setup_rows, setup_failed) = if restored.repositories.is_empty() {
                    (Vec::new(), false)
                } else {
                    run_task_folder_setups(&home, &restored, json)?
                };
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "folder": folder.display().to_string(),
                            "restored": outcome.restored,
                            "existing": outcome.existing,
                            "setup": setup_rows,
                            "setup_failed": setup_failed,
                        }))?
                    );
                } else {
                    println!(
                        "restored {} checkout(s) in {}",
                        outcome.restored.len(),
                        folder.display()
                    );
                    for path in &outcome.restored {
                        println!("  {path}");
                    }
                }
                if setup_failed {
                    anyhow::bail!("repository setup failed; the task folder is restored");
                }
                return Ok(());
            }
            if let Some(cli::WorktreesCommand::RenameBranch {
                folder,
                branch,
                json,
            }) = command
            {
                let record = worktree::rename_task_folder_branch(&folder, &branch)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&record)?);
                } else {
                    println!("renamed {} to {}", record.path, record.branch);
                    for repository in &record.repositories {
                        println!("  {} -> {}", repository.source, repository.path);
                    }
                }
                return Ok(());
            }
            if let Some(cli::WorktreesCommand::Create {
                title,
                repo,
                branch,
                json,
            }) = command
            {
                let run_id = uuid::Uuid::new_v4().to_string();
                let plan =
                    worktree::plan_task_folder(&home, &run_id, &title, &repo, branch.as_deref())?;
                let record = worktree::create_task_folder(plan)?;
                if !json {
                    println!("created task folder {} on {}", record.path, record.branch);
                    for repository in &record.repositories {
                        println!("  {} -> {}", repository.source, repository.path);
                    }
                    for skipped in &record.skipped {
                        println!("  left out {} ({})", skipped.source, skipped.reason);
                    }
                }
                let (setup_rows, setup_failed) = run_task_folder_setups(&home, &record, json)?;
                if json {
                    let mut value = serde_json::to_value(&record)?;
                    value["setup"] = serde_json::Value::Array(setup_rows);
                    println!("{}", serde_json::to_string_pretty(&value)?);
                }
                if setup_failed {
                    anyhow::bail!("repository setup failed; the task folder is created");
                }
                return Ok(());
            }
            if let Some(cli::WorktreesCommand::Ship { folder, json }) = command {
                let plan = baton::task_folder_ship::plan(&folder)?;
                let store = open_store(None)?;
                let mut warnings = Vec::new();
                let results = baton::task_folder_ship::execute(&plan, |step| {
                    if let Some(sha) = step.commit_sha {
                        if let Err(error) = write_ship_audit(
                            &store,
                            &home,
                            baton::audit::AuditAction::GitCommit,
                            sha,
                            serde_json::json!({
                                "sha": sha,
                                "files": step.repo.commit.as_ref().map(|commit| commit.files.len()).unwrap_or(0),
                                "mode": "all changes",
                            }),
                        ) {
                            warnings.push(error.to_string());
                        }
                    }
                    if step.pushed {
                        let target = format!("refs/heads/{}", step.repo.branch);
                        if let Err(error) = write_ship_audit(
                            &store,
                            &home,
                            baton::audit::AuditAction::GitPush,
                            &target,
                            serde_json::json!({
                                "remote": step.repo.remote,
                                "remote_branch": step.repo.branch,
                                "branch": step.repo.branch,
                                "head": step.head,
                            }),
                        ) {
                            warnings.push(error.to_string());
                        }
                    }
                });
                let status = baton::task_folder_ship::status(&results);
                if json {
                    let rows = results
                        .iter()
                        .map(|result| {
                            serde_json::json!({
                                "label": result.label,
                                "checkout": result.checkout.to_string_lossy(),
                                "branch": result.branch,
                                "status": result.status.as_str(),
                                "commit_sha": result.commit_sha,
                                "remote": result.remote,
                                "error": result.error,
                            })
                        })
                        .collect::<Vec<_>>();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "folder": plan.folder.to_string_lossy(),
                            "branch": plan.branch,
                            "status": status,
                            "repositories": rows,
                            "audit_warnings": warnings,
                        }))?
                    );
                } else {
                    for result in &results {
                        let detail = match result.status {
                            baton::task_folder_ship::ShipStatus::CommittedAndPushed => format!(
                                "committed {} | pushed {}",
                                result.commit_sha.as_deref().unwrap_or(""),
                                result.remote.as_deref().unwrap_or("")
                            ),
                            baton::task_folder_ship::ShipStatus::Pushed => {
                                format!("pushed {}", result.remote.as_deref().unwrap_or(""))
                            }
                            baton::task_folder_ship::ShipStatus::Skipped => {
                                format!("skipped | {}", result.error.as_deref().unwrap_or(""))
                            }
                            baton::task_folder_ship::ShipStatus::Failed => {
                                format!("failed | {}", result.error.as_deref().unwrap_or(""))
                            }
                            baton::task_folder_ship::ShipStatus::NotRun => "not run".to_string(),
                        };
                        println!("{} | {} | {detail}", result.label, result.status.as_str());
                    }
                    println!("ship {status} | {} checkout(s)", plan.repositories.len());
                    for warning in &warnings {
                        println!("audit warning: {warning}");
                    }
                }
                if status == "failed" {
                    anyhow::bail!("repository ship failed; earlier checkouts are already pushed");
                }
                return Ok(());
            }
            if let Some(cli::WorktreesCommand::Pr { folder, json }) = command {
                let plan = baton::task_folder_pr::plan(&folder, None)?;
                let store = open_store(None)?;
                let mut warnings = Vec::new();
                let results = baton::task_folder_pr::execute(&plan, |step| {
                    if let Some(outcome) = step.outcome {
                        let payload = serde_json::json!({
                            "url": &outcome.url,
                            "number": outcome.number,
                            "branch": &step.repo.plan.branch,
                            "base": &step.repo.plan.base,
                            "commits": step.repo.plan.commit_count,
                        });
                        if let Err(error) = write_ship_audit(
                            &store,
                            &home,
                            baton::audit::AuditAction::GitPr,
                            &outcome.url,
                            payload,
                        ) {
                            warnings.push(error.to_string());
                        }
                    }
                });
                let status = baton::task_folder_pr::status(&results);
                if json {
                    let rows = results
                        .iter()
                        .map(|result| {
                            serde_json::json!({
                                "label": result.label,
                                "checkout": result.checkout.to_string_lossy(),
                                "branch": result.branch,
                                "status": result.status.as_str(),
                                "url": result.url,
                                "number": result.number,
                                "error": result.error,
                            })
                        })
                        .collect::<Vec<_>>();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "folder": plan.folder.to_string_lossy(),
                            "branch": plan.branch,
                            "status": status,
                            "repositories": rows,
                            "audit_warnings": warnings,
                        }))?
                    );
                } else {
                    for result in &results {
                        let detail = match result.status {
                            baton::task_folder_pr::PrStatus::Created => {
                                format!("opened {}", result.url.as_deref().unwrap_or(""))
                            }
                            baton::task_folder_pr::PrStatus::Skipped => {
                                format!("skipped | {}", result.error.as_deref().unwrap_or(""))
                            }
                            baton::task_folder_pr::PrStatus::Failed => {
                                format!("failed | {}", result.error.as_deref().unwrap_or(""))
                            }
                            baton::task_folder_pr::PrStatus::NotRun => "not run".to_string(),
                        };
                        println!("{} | {} | {detail}", result.label, result.status.as_str());
                    }
                    println!(
                        "pull requests {status} | {} checkout(s)",
                        plan.repositories.len()
                    );
                    for warning in &warnings {
                        println!("audit warning: {warning}");
                    }
                }
                if status == "failed" {
                    anyhow::bail!(
                        "pull request creation failed; earlier checkouts already have pull requests"
                    );
                }
                return Ok(());
            }
            let (shipped_branches, store_warning) = match open_store(None)
                .and_then(|store| store.shipped_worktree_branches())
            {
                Ok(branches) => (branches, None),
                Err(error) if clean && error.downcast_ref::<store::ClientRefusal>().is_some() => {
                    return Err(error);
                }
                Err(error) => (
                    Vec::new(),
                    Some(format!("could not read shipped PR markers: {error}")),
                ),
            };
            let is_shipped = |entry: &worktree::ManagedWorktree| {
                entry
                    .branch
                    .as_ref()
                    .map(|branch| shipped_branches.iter().any(|shipped| shipped == branch))
                    .unwrap_or(false)
            };
            let entries_json = |entries: &[worktree::ManagedWorktree]| {
                entries
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "path": entry.path.display().to_string(),
                            "run": entry.run,
                            "task": entry.task,
                            "branch": entry.branch,
                            "repo_root": entry.repo_root.as_ref().map(|root| root.display().to_string()),
                            "head": entry.head,
                            "dirty": entry.dirty,
                            "merged": entry.merged,
                            "shipped": is_shipped(entry),
                            "error": entry.error,
                        })
                    })
                    .collect::<Vec<_>>()
            };
            if clean {
                let teardown_store = open_store(None).map_err(|error| format!("{error:#}"));
                let before_remove = |entry: &worktree::ManagedWorktree| -> anyhow::Result<()> {
                    let store = match teardown_store.as_ref() {
                        Ok(store) => store,
                        // Without the trust store Baton cannot tell whether a
                        // teardown exists, so removing the checkout would skip
                        // a command the repository asked for.
                        Err(error) => anyhow::bail!("teardown trust unavailable: {error}"),
                    };
                    for warning in worktree::teardown_before_remove(
                        store,
                        &home,
                        baton::audit::LOCAL_CLI_ACTOR,
                        entry,
                    )? {
                        eprintln!("teardown audit warning: {warning}");
                    }
                    Ok(())
                };
                let mut cleanup = worktree::clean_managed_with_hook(
                    &home,
                    run.as_deref(),
                    force,
                    &shipped_branches,
                    &before_remove,
                )?;
                if let Some(warning) = store_warning {
                    cleanup.warnings.push(warning);
                }
                let remaining: Vec<_> = worktree::list_managed(&home)?
                    .into_iter()
                    .filter(|entry| {
                        run.as_deref()
                            .map(|filter| worktree::run_matches(entry, filter))
                            .unwrap_or(true)
                    })
                    .collect();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "worktrees": entries_json(&remaining),
                            "removed": entries_json(&cleanup.removed),
                            "skipped": cleanup.skipped.iter().map(|skip| serde_json::json!({
                                "path": skip.path.display().to_string(),
                                "branch": skip.branch,
                                "reason": skip.reason,
                            })).collect::<Vec<_>>(),
                            "warnings": cleanup.warnings,
                        }))?
                    );
                } else {
                    if cleanup.removed.is_empty() {
                        println!("removed no worktrees");
                    } else {
                        println!("removed {} worktree(s)", cleanup.removed.len());
                        for entry in &cleanup.removed {
                            println!(
                                "  {} | {}",
                                entry.branch.as_deref().unwrap_or("-"),
                                entry.path.display()
                            );
                        }
                    }
                    for skip in &cleanup.skipped {
                        println!(
                            "  skipped {} | {}",
                            skip.branch.as_deref().unwrap_or("-"),
                            skip.reason
                        );
                    }
                    for warning in &cleanup.warnings {
                        println!("  warning: {warning}");
                    }
                    if !remaining.is_empty() {
                        println!("{} worktree(s) remain", remaining.len());
                    }
                }
            } else {
                let entries: Vec<_> = worktree::list_managed(&home)?
                    .into_iter()
                    .filter(|entry| {
                        run.as_deref()
                            .map(|filter| worktree::run_matches(entry, filter))
                            .unwrap_or(true)
                    })
                    .collect();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "worktrees": entries_json(&entries),
                        }))?
                    );
                } else if entries.is_empty() {
                    println!(
                        "no managed worktrees under {}",
                        home.join("worktrees").display()
                    );
                } else {
                    for entry in &entries {
                        let state = match (&entry.error, entry.dirty, entry.merged) {
                            (Some(error), _, _) => format!("invalid: {error}"),
                            (None, true, _) => "dirty".to_string(),
                            (None, false, true) => "clean | merged".to_string(),
                            (None, false, false) if is_shipped(entry) => {
                                "clean | shipped".to_string()
                            }
                            (None, false, false) => "clean | unmerged".to_string(),
                        };
                        println!(
                            "{}  {}/{}  {}  {}",
                            state,
                            entry.run,
                            entry.task,
                            entry.branch.as_deref().unwrap_or("-"),
                            entry.path.display()
                        );
                    }
                }
            }
            Ok(())
        }
        cli::Commands::Rewind {
            thread_id,
            turn,
            native,
            json,
        } => {
            if turn < 1 {
                anyhow::bail!("--turn must be at least 1");
            }
            let store = open_store(None)?;
            let source = match thread_id.as_deref().or(cli.thread.as_deref()) {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no threads in this directory yet"))?,
            };
            let mut provider_retry_skipped = false;
            let native_reverted = if native {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let recorder_store = Arc::new(Mutex::new(open_store(None)?));
                let recorder = process::ProcessRecorder::new(recorder_store, source.cwd.clone());
                let outcome = runtime.block_on(provider_runtime::rewind_to_turn(
                    &store, &home, &source, turn, recorder,
                ))?;
                provider_retry_skipped = outcome.provider_retry_skipped;
                true
            } else {
                store.rewind_thread(&source.id, turn)?;
                false
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": source.id,
                        "from_turn": turn,
                        "native": native_reverted,
                        "provider_session_preserved": native_reverted,
                        "provider_retry_skipped": provider_retry_skipped,
                    }))?
                );
            } else {
                println!(
                    "rewound {} from turn {}{}{}",
                    &source.id[..8.min(source.id.len())],
                    turn,
                    if native_reverted {
                        " (native, provider session preserved)"
                    } else {
                        ""
                    },
                    if provider_retry_skipped {
                        " (completed pending store rewind)"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }
        cli::Commands::Import => {
            let store = open_store(None)?;
            let resolved = resolve_config(&home, &cwd);
            let claude_dir = cli
                .claude_home
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(paths::claude_global_settings_dir)
                .join("projects");
            let codex_home = cli
                .codex_home
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(paths::codex_global_home)
                .join("sessions");
            let cursor_home = cli
                .cursor_home
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(paths::cursor_global_home);
            let grok_home = cli
                .grok_home
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(paths::grok_global_home);
            let gemini_home = paths::gemini_global_home();
            let opencode = scanner::opencode_binary();
            let imported_keys = store.native_session_keys()?;
            let sessions = scanner::recent_sessions_with_imported(
                &imported_keys,
                scanner::SessionSources {
                    claude_projects: &claude_dir,
                    codex_sessions: &codex_home,
                    cursor_home: Some(&cursor_home),
                    grok_home: Some(&grok_home),
                    gemini_home: Some(&gemini_home),
                    opencode_bin: Some(&opencode),
                },
                None,
                cli.limit,
            )?;
            let mut imported = 0;
            let mut skipped = 0;
            for mut session in sessions {
                if cli.dry_run {
                    println!(
                        "[dry-run] {} {}  {}",
                        session.provider,
                        &session.native_session_id[..8.min(session.native_session_id.len())],
                        session.title
                    );
                    continue;
                }
                if let Err(error) = scanner::hydrate_session(&mut session) {
                    println!(
                        "skipped {} {}: {error}",
                        session.provider,
                        &session.native_session_id[..8.min(session.native_session_id.len())]
                    );
                    skipped += 1;
                    continue;
                }
                let thread = store.import_discovered_session(
                    &session,
                    &cwd.to_string_lossy(),
                    &resolved.for_provider(session.provider).model,
                )?;
                imported += 1;
                println!(
                    "imported {} {} as {}  {}",
                    session.provider,
                    &session.native_session_id[..8.min(session.native_session_id.len())],
                    &thread.id[..8],
                    thread.title
                );
            }
            if !cli.dry_run {
                if skipped == 0 {
                    println!("imported {imported}");
                } else {
                    println!("imported {imported}, skipped {skipped}");
                }
            }
            Ok(())
        }
        cli::Commands::Checkpoints { thread_id } => {
            let store = open_store(None)?;
            let thread = resolve_thread(&store, &thread_id)?;
            let checkpoints = store.list_checkpoints(&thread.id)?;
            if checkpoints.is_empty() {
                println!("no checkpoints yet");
                return Ok(());
            }
            for checkpoint in checkpoints {
                println!("turn {:>3}  {}", checkpoint.turn, checkpoint.git_ref);
            }
            Ok(())
        }
        cli::Commands::Diff { thread_id, turn } => {
            let store = open_store(None)?;
            let thread = resolve_thread(&store, &thread_id)?;
            let checkpoints = store.list_checkpoints(&thread.id)?;
            if checkpoints.is_empty() {
                anyhow::bail!("no checkpoints yet");
            }
            let checkpoint = match turn {
                Some(turn) => checkpoints
                    .into_iter()
                    .find(|checkpoint| checkpoint.turn == turn)
                    .ok_or_else(|| anyhow::anyhow!("no checkpoint for turn {turn}"))?,
                None => checkpoints
                    .last()
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("no checkpoints"))?,
            };
            let diff = checkpoints::diff_checkpoint_against_worktree(
                Path::new(&thread.cwd),
                &checkpoint.git_ref,
            )?;
            if diff.is_empty() {
                println!("(no differences)");
            } else {
                println!("{diff}");
            }
            Ok(())
        }
        cli::Commands::Restore {
            thread_id,
            turn,
            force,
        } => {
            let store = open_store(None)?;
            let thread = resolve_thread(&store, &thread_id)?;
            let checkpoint = store
                .get_checkpoint(&thread.id, turn)?
                .ok_or_else(|| anyhow::anyhow!("no checkpoint for turn {turn}"))?;
            let consent = if force {
                checkpoints::RestoreConsent::Force
            } else {
                checkpoints::RestoreConsent::Safe
            };
            checkpoints::restore_thread_checkpoint(&store, &thread, &checkpoint.git_ref, consent)?;
            println!("restored {} to {}", thread.cwd, checkpoint.git_ref);
            Ok(())
        }
        cli::Commands::UsagePricingRefresh => {
            baton::usage_pricing::refresh_if_stale(&home);
            Ok(())
        }
        cli::Commands::Usage {
            thread_id,
            by,
            json,
        } => {
            let store = open_store(None)?;
            if let Some(group) = by {
                let group = match group {
                    cli::UsageGroupBy::Day => UsageGroup::Day,
                    cli::UsageGroupBy::Model => UsageGroup::Model,
                    cli::UsageGroupBy::Provider => UsageGroup::Provider,
                };
                let filter = match &thread_id {
                    Some(thread_id) => Some(resolve_thread(&store, thread_id)?.id),
                    None => None,
                };
                let rows = store.list_usage(filter.as_deref())?;
                let grouped = group_usage(&rows, group);
                if json {
                    let groups = grouped
                        .iter()
                        .map(|(key, totals)| {
                            serde_json::json!({
                                "key": key,
                                "turns": totals.turns,
                                "input_tokens": totals.input_tokens,
                                "output_tokens": totals.output_tokens,
                                "cache_read_tokens": totals.cache_read_tokens,
                                "cache_creation_tokens": totals.cache_creation_tokens,
                                "cost_usd": totals.cost_usd,
                                "cost_estimated": totals.cost_estimated,
                            })
                        })
                        .collect::<Vec<_>>();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "by": group.as_str(),
                            "groups": groups,
                        }))?
                    );
                } else if grouped.is_empty() {
                    println!("no usage yet");
                } else {
                    for (key, totals) in grouped {
                        println!(
                            "{:<24} {:>3} turns  {}",
                            key,
                            totals.turns,
                            format_usage_line(&totals)
                        );
                    }
                }
                return Ok(());
            }
            let threads = match thread_id {
                Some(thread_id) => vec![resolve_thread(&store, &thread_id)?],
                None => store.list_threads(None)?,
            };
            if threads.is_empty() {
                anyhow::bail!("no threads found");
            }
            let mut entries = Vec::new();
            for thread in threads {
                let rows = store.list_usage(Some(&thread.id))?;
                if rows.is_empty() {
                    continue;
                }
                let totals = sum_usage(&rows);
                let model =
                    baton::provider_runtime::effective_thread_model(&store, &home, &thread)?;
                if json {
                    entries.push(serde_json::json!({
                        "thread_id": thread.id,
                        "title": thread.title,
                        "provider": thread.provider_key.as_str(),
                        "model": model,
                        "turns": totals.turns,
                        "input_tokens": totals.input_tokens,
                        "output_tokens": totals.output_tokens,
                        "cache_read_tokens": totals.cache_read_tokens,
                        "cache_creation_tokens": totals.cache_creation_tokens,
                        "cost_usd": totals.cost_usd,
                        "cost_estimated": totals.cost_estimated,
                    }));
                    continue;
                }
                let rate = cache_hit_rate(&totals.total_usage());
                let rate_label = match rate {
                    None => "n/a".to_string(),
                    Some(rate) => format!("{:.0}%", rate * 100.0),
                };
                println!(
                    "{}  {}/{}  {}  {}  hit {}",
                    &thread.id[..8],
                    thread.provider_key,
                    model,
                    thread.title,
                    format_usage_line(&totals),
                    rate_label
                );
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "threads": entries,
                    }))?
                );
            }
            Ok(())
        }
        cli::Commands::Memories { action, json } => {
            if cli.thread.is_some() {
                anyhow::bail!(
                    "memories uses -C/--cwd for a project; -t/--thread is only for threads"
                );
            }
            let store = open_store(None)?;
            let project = baton::memory::project_key(&cwd.to_string_lossy());
            match action {
                None => {
                    let rows = store.list_memories(&project)?;
                    if json {
                        let memories: Vec<_> = rows
                            .iter()
                            .map(|memory| {
                                serde_json::json!({
                                    "id": memory.id,
                                    "scope": memory.scope,
                                    "cwd": memory.cwd,
                                    "text": memory.text,
                                    "created_at": memory.created_at,
                                    "updated_at": memory.updated_at,
                                })
                            })
                            .collect();
                        println!(
                            "{}",
                            serde_json::json!({
                                "schema_version": 1,
                                "count": rows.len(),
                                "memories": memories,
                            })
                        );
                    } else if rows.is_empty() {
                        println!("memories: none");
                    } else {
                        println!("memories: {}", rows.len());
                        for memory in rows {
                            println!("  {}. {} | {}", memory.id, memory.scope, memory.text);
                        }
                    }
                }
                Some(cli::MemoriesCommand::Add { global, text }) => {
                    let text = text.join(" ");
                    if text.trim().is_empty() {
                        anyhow::bail!("usage: baton memories add [--global] <text>");
                    }
                    let scope = if global { "global" } else { "project" };
                    let audit = cli_audit_event(
                        &home,
                        audit::AuditAction::MemoryAdd,
                        None,
                        serde_json::json!({
                            "scope": scope,
                            "project": project,
                            "text_len": text.chars().count(),
                        }),
                    )?;
                    let (id, _) = store.add_memory_with_audit(scope, &project, &text, &audit)?;
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "schema_version": 1,
                                "action": "add",
                                "id": id,
                                "scope": scope,
                            })
                        );
                    } else {
                        println!("memory {id} saved ({scope})");
                    }
                }
                Some(cli::MemoriesCommand::Remove { id }) => {
                    let audit = cli_audit_event(
                        &home,
                        audit::AuditAction::MemoryRemove,
                        None,
                        serde_json::json!({ "project": project, "id": id }),
                    )?;
                    if store
                        .remove_memory_with_audit(&project, id, &audit)?
                        .is_none()
                    {
                        anyhow::bail!("memory {id} not found for this project");
                    }
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "schema_version": 1,
                                "action": "remove",
                                "id": id,
                                "removed": true,
                            })
                        );
                    } else {
                        println!("memory {id} removed");
                    }
                }
                Some(cli::MemoriesCommand::Clear { global, yes }) => {
                    if global && !yes {
                        anyhow::bail!("refusing to clear every global memory without --yes");
                    }
                    let scope = if global { "global" } else { "project" };
                    let audit = cli_audit_event(
                        &home,
                        audit::AuditAction::MemoryClear,
                        Some(if global { "global" } else { project.as_str() }),
                        serde_json::json!({ "project": project, "global": global }),
                    )?;
                    let (cleared, _) = store.clear_memories_with_audit(&project, global, &audit)?;
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "schema_version": 1,
                                "action": "clear",
                                "scope": scope,
                                "cleared": cleared,
                            })
                        );
                    } else {
                        println!("cleared {cleared} {scope} memory(s)");
                    }
                }
            }
            Ok(())
        }
        cli::Commands::Default { provider } => {
            let parsed = ProviderId::parse(&provider)
                .ok_or_else(|| anyhow::anyhow!("unknown provider {provider}, expected claude, codex, cursor, grok, opencode, or antigravity"))?;
            crate::config::update_config_file(&home, true, |file| {
                file.default_provider = Some(parsed.as_str().to_string());
                Ok(())
            })?;
            println!("default provider set to {provider}");
            Ok(())
        }
        cli::Commands::Login { provider } => {
            let provider = ProviderId::parse(&provider)
                .ok_or_else(|| anyhow::anyhow!("unknown provider {provider}, expected claude, codex, cursor, grok, opencode, or antigravity"))?;
            run_provider_login(&home, provider)?;
            if provider == ProviderId::Cursor {
                println!("cursor login complete");
            }
            Ok(())
        }
        cli::Commands::Logout { provider } => {
            let provider = ProviderId::parse(&provider)
                .ok_or_else(|| anyhow::anyhow!("unknown provider {provider}, expected claude, codex, cursor, grok, opencode, or antigravity"))?;
            run_provider_logout(&home, provider)?;
            match open_store(None)
                .and_then(|store| store.clear_provider_sessions_for_provider(provider))
            {
                Ok(1) => println!("cleared 1 stored {} session", provider.as_str()),
                Ok(cleared) => println!("cleared {cleared} stored {} sessions", provider.as_str()),
                Err(error) => eprintln!(
                    "warning: could not clear stored {} sessions: {error}",
                    provider.as_str()
                ),
            }
            Ok(())
        }
        cli::Commands::Skills { command } => match command {
            cli::SkillsCommand::Search { query, url, json } => {
                let Some(url) = url.or_else(skills_registry::default_url) else {
                    anyhow::bail!(
                        "set {} or pass --url for the skill registry",
                        skills_registry::REGISTRY_URL_ENV
                    );
                };
                let index = skills_registry::fetch(&url)?;
                let found = skills_registry::search(&index, &query.join(" "));
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "skills": found.iter().map(|skill| serde_json::json!({
                                "name": skill.name,
                                "version": skill.version,
                                "description": skill.description,
                                "archive": skill.archive,
                                "sha256": skill.sha256,
                            })).collect::<Vec<_>>(),
                        }))?
                    );
                } else if found.is_empty() {
                    println!("no skills match the registry query");
                } else {
                    for skill in found {
                        if skill.description.is_empty() {
                            println!("{} | {}", skill.name, skill.version);
                        } else {
                            println!("{} | {} | {}", skill.name, skill.version, skill.description);
                        }
                    }
                }
                Ok(())
            }
            cli::SkillsCommand::Install {
                name,
                url,
                harness,
                project,
                update,
                json,
            } => {
                if !matches!(harness.as_str(), "claude" | "codex") {
                    anyhow::bail!("skill harness must be claude or codex");
                }
                if update && !project {
                    anyhow::bail!("--update requires --project");
                }
                let Some(url) = url.or_else(skills_registry::default_url) else {
                    anyhow::bail!(
                        "set {} or pass --url for the skill registry",
                        skills_registry::REGISTRY_URL_ENV
                    );
                };
                let index = skills_registry::fetch(&url)?;
                let skill = index
                    .skills
                    .iter()
                    .find(|skill| skill.name == name)
                    .ok_or_else(|| anyhow::anyhow!("skill {name} is not in the registry"))?;
                let outcome = skills_registry::install(
                    &home,
                    skill,
                    &harness,
                    if project { Some(cwd.as_path()) } else { None },
                    update,
                )?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "name": skill.name,
                            "version": outcome.version,
                            "path": outcome.path.display().to_string(),
                            "already_installed": outcome.already,
                            "updated": outcome.updated,
                        }))?
                    );
                } else {
                    println!(
                        "{} {} {} into {}",
                        if outcome.already {
                            "already installed"
                        } else if outcome.updated {
                            "updated"
                        } else {
                            "installed"
                        },
                        skill.name,
                        outcome.version,
                        outcome.path.display()
                    );
                }
                Ok(())
            }
        },
        cli::Commands::Secret { command } => match command {
            cli::SecretCommand::Set { name } => {
                use std::io::Read;
                let mut secret = String::new();
                std::io::stdin().read_to_string(&mut secret)?;
                let secret = secret.trim_end_matches(['\r', '\n']);
                mcp_secret::set(&name, secret)?;
                println!("stored MCP secret {name}");
                Ok(())
            }
            cli::SecretCommand::Remove { name } => {
                mcp_secret::remove(&name)?;
                println!("removed MCP secret {name}");
                Ok(())
            }
            cli::SecretCommand::List { json } => {
                let registry = sync::load_mcp_registry(&home)?;
                let rows = mcp_secret::referenced_names(&registry)
                    .into_iter()
                    .map(|name| (name.clone(), mcp_secret::stored(&name)))
                    .collect::<Vec<_>>();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "secrets": rows
                                .iter()
                                .map(|(name, stored)| serde_json::json!({
                                    "name": name,
                                    "stored": stored,
                                }))
                                .collect::<Vec<_>>(),
                        }))?
                    );
                } else if rows.is_empty() {
                    println!("no MCP secret references in the registry");
                } else {
                    for (name, stored) in rows {
                        println!("{name} | {}", if stored { "stored" } else { "missing" });
                    }
                }
                Ok(())
            }
            cli::SecretCommand::Check { json } => {
                let rows = ProviderId::all()
                    .iter()
                    .map(|provider| config::provider_secret(*provider, &home, &cwd))
                    .collect::<Vec<_>>();
                if json {
                    let providers = rows
                        .iter()
                        .map(|row| {
                            serde_json::json!({
                                "provider": row.provider.as_str(),
                                "profile": row.profile,
                                "mode": row.mode.as_str(),
                                "key_source": row.key_source.as_str(),
                                "key_variable": row.key_variable,
                                "key_present": row.key_present,
                                "base_url_present": row.base_url_present,
                                "recipe": row.recipe.map(|source| source.as_str()),
                                "recipe_ready": row.recipe_ready,
                                "env_file_warning": row.env_file_warning,
                                "command_warning": row.command_warning,
                            })
                        })
                        .collect::<Vec<_>>();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": 1,
                            "providers": providers,
                        }))?
                    );
                } else {
                    for row in &rows {
                        let profile = row
                            .profile
                            .as_deref()
                            .map(|name| format!(" | profile {name}"))
                            .unwrap_or_default();
                        let mut warning = row
                            .env_file_warning
                            .as_deref()
                            .map(|warning| format!("; env file ignored: {warning}"))
                            .unwrap_or_default();
                        if let Some(command) = row.command_warning.as_deref() {
                            warning.push_str(&format!("; key command failed: {command}"));
                        }
                        if row.mode == config::AuthMode::Subscription {
                            let extra = if row.key_present {
                                format!("; key also present from {}", row.key_source.as_str())
                            } else {
                                String::new()
                            };
                            println!(
                                "{:<12} subscription | harness login{extra}{profile}{warning}",
                                row.provider.as_str(),
                            );
                        } else {
                            let readiness = if row.recipe_ready {
                                match row.recipe {
                                    Some(source) => format!("ready ({})", source.label()),
                                    None => "key set".to_string(),
                                }
                            } else if row.key_present {
                                "endpoint missing".to_string()
                            } else {
                                "key missing".to_string()
                            };
                            println!(
                                "{:<12} api | {:<14} | {} | {readiness}{profile}{warning}",
                                row.provider.as_str(),
                                row.key_source.as_str(),
                                row.key_variable,
                            );
                        }
                    }
                }
                Ok(())
            }
        },
        cli::Commands::Search { query, all, json } => {
            let query = query.join(" ");
            if query.trim().is_empty() {
                anyhow::bail!("usage: baton search <query> [--all] [--json]");
            }
            let store = open_store(None)?;
            let cwd_filter = (!all).then(|| cwd.to_string_lossy().to_string());
            let results = store.search_messages(cwd_filter.as_deref(), &query, cli.limit)?;
            if json {
                let values: Vec<serde_json::Value> = results
                    .iter()
                    .map(|result| {
                        serde_json::json!({
                            "schema_version": status::SCHEMA_VERSION,
                            "kind": if result.role == "thread" { "thread" } else { "message" },
                            "thread_id": result.thread_id,
                            "title": result.title,
                            "message_id": result.message_id,
                            "turn": result.turn,
                            "role": result.role,
                            "provider": result.provider,
                            "model": result.model,
                            "text": result.text,
                            "created_at": result.created_at,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "query": query,
                        "all": all,
                        "count": values.len(),
                        "results": values,
                    }))?
                );
                return Ok(());
            }
            println!("query: {query}");
            println!("results: {}", results.len());
            for result in results {
                if result.role == "thread" {
                    println!(
                        "{}  thread  {}",
                        &result.thread_id[..8.min(result.thread_id.len())],
                        result.title
                    );
                } else {
                    println!(
                        "{}  turn {}  {}  {}",
                        &result.thread_id[..8.min(result.thread_id.len())],
                        result.turn,
                        result.role,
                        search_snippet(&result.text, &query)
                    );
                }
            }
            Ok(())
        }
        cli::Commands::Files {
            query,
            ignored,
            json,
        } => {
            let query = query.join(" ");
            let root = std::fs::canonicalize(&cwd).map_err(|error| {
                anyhow::anyhow!("cannot resolve -C directory {}: {error}", cwd.display())
            })?;
            let project = files::recent_project_key(&root.to_string_lossy());
            let recent = open_store(None)
                .and_then(|store| {
                    let _ = store.prune_missing_recent_projects();
                    store.list_recent_files(&project, crate::store::RECENT_FILE_LIMIT)
                })
                .unwrap_or_default();
            let listing = files::list_files(
                &root,
                files::FileOptions {
                    query: (!query.trim().is_empty()).then_some(query.as_str()),
                    limit: cli.limit,
                    include_ignored: ignored,
                    recent: &recent,
                },
            )?;
            if json {
                print_json(&serde_json::json!({
                    "schema_version": files::SCHEMA_VERSION,
                    "cwd": root.to_string_lossy(),
                    "query": query,
                    "ignored": ignored,
                    "limit": cli.limit,
                    "truncated": listing.truncated,
                    "capped": listing.capped,
                    "count": listing.files.len(),
                    "files": listing.files,
                }))?;
            } else {
                print_file_paths(&listing.files)?;
                if listing.capped {
                    eprintln!("results truncated at the 20,001-match cap; refine the query");
                } else if listing.truncated {
                    eprintln!("showing {} files; raise --limit", listing.files.len());
                }
            }
            Ok(())
        }
        cli::Commands::Grep {
            query,
            case_sensitive,
            word,
            regex,
            json,
        } => {
            let query = query.join(" ");
            let root = std::fs::canonicalize(&cwd).map_err(|error| {
                anyhow::anyhow!("cannot resolve -C directory {}: {error}", cwd.display())
            })?;
            let listing = grep::search(
                &root,
                grep::ContentOptions {
                    query: query.trim(),
                    limit: cli.limit,
                    case_sensitive,
                    word,
                    regex,
                },
            )?;
            if json {
                let matches = listing
                    .matches
                    .iter()
                    .map(|matched| {
                        serde_json::json!({
                            "path": matched.path,
                            "line": matched.line,
                            "text": matched.text,
                        })
                    })
                    .collect::<Vec<_>>();
                print_json(&serde_json::json!({
                    "schema_version": grep::SCHEMA_VERSION,
                    "cwd": root.to_string_lossy(),
                    "query": query.trim(),
                    "case_sensitive": case_sensitive,
                    "word": word,
                    "regex": regex,
                    "limit": cli.limit,
                    "truncated": listing.truncated,
                    "count": listing.matches.len(),
                    "matches": matches,
                }))?;
            } else {
                let lines = listing
                    .matches
                    .iter()
                    .map(|matched| {
                        if matched.text.is_empty() {
                            format!("{}:{}", matched.path, matched.line)
                        } else {
                            format!("{}:{}: {}", matched.path, matched.line, matched.text)
                        }
                    })
                    .collect::<Vec<_>>();
                print_file_paths(&lines)?;
                if listing.truncated {
                    eprintln!("results truncated; refine the query or raise --limit");
                }
            }
            Ok(())
        }
        cli::Commands::Open { path, print } => {
            let literal = path.trim();
            let (path, line, target) = match files::resolve_project_file(&cwd, Path::new(literal)) {
                Ok(target) => (literal.to_string(), None, target),
                Err(_) => {
                    let (path, line) = files::split_line_target(&path);
                    let target = files::resolve_project_file(&cwd, Path::new(&path))?;
                    (path, line, target)
                }
            };
            let root = std::fs::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone());
            if let Ok(relative) = target.strip_prefix(&root) {
                let project = files::recent_project_key(&root.to_string_lossy());
                if let Ok(store) = open_store(None) {
                    let relative = relative.to_string_lossy().replace('\\', "/");
                    let _ = store.record_recent_file(&project, &relative);
                }
            }
            let editor = files::editor_from_env().ok_or_else(|| {
                anyhow::anyhow!(
                    "no editor configured; set VISUAL or EDITOR, for example `EDITOR=vim baton open {path}`"
                )
            })?;
            let command = files::build_open_command_at_line(&editor, &target, line)?;
            if print {
                print_file_paths(&[command.shell_line()])?;
            } else {
                command.run(&cwd)?;
            }
            Ok(())
        }
        cli::Commands::Activity { json } => {
            let store = open_store(None)?;
            let thread = match cli.thread.as_deref() {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no threads in this directory yet"))?,
            };
            let turns = store.list_turn_records(&thread.id)?;
            let messages = store.list_messages(&thread.id)?;
            let usage = store.list_usage(Some(&thread.id))?;
            let rows = activity::build(&thread, &turns, &messages, &usage);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&activity::to_json(&thread.id, &rows))?
                );
            } else if rows.is_empty() {
                println!("activity: no turns");
            } else {
                println!(
                    "thread: {} {}",
                    &thread.id[..8.min(thread.id.len())],
                    thread.title
                );
                for row in &rows {
                    println!("{}", activity::summary(row));
                }
            }
            Ok(())
        }
        cli::Commands::Turns { thread_id, json } => {
            let store = open_store(None)?;
            let thread = match thread_id.as_deref().or(cli.thread.as_deref()) {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no threads in this directory yet"))?,
            };
            let turns = store.list_turn_records(&thread.id)?;
            if json {
                let values: Vec<serde_json::Value> = turns
                    .iter()
                    .map(|turn| {
                        let open = !turn.phase.is_terminal();
                        serde_json::json!({
                            "schema_version": status::SCHEMA_VERSION,
                            "turn": turn.turn,
                            "phase": turn.phase.as_str(),
                            "open": open,
                            "stale_hint": if open { Some(status::STALE_HINT) } else { None },
                            "provider": turn.provider.as_str(),
                            "provider_key": turn.provider_key.as_str(),
                            "model": turn.model,
                            "started_at": turn.started_at,
                            "ended_at": turn.ended_at,
                            "provider_turn_id": turn.provider_turn_id,
                            "error": turn.error,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&values)?);
                return Ok(());
            }
            if turns.is_empty() {
                println!("no turn records");
            } else {
                println!(
                    "thread: {} {}",
                    &thread.id[..8.min(thread.id.len())],
                    thread.title
                );
                println!("turns: {}", turns.len());
                let mut has_open = false;
                for turn in turns {
                    if !turn.phase.is_terminal() {
                        has_open = true;
                    }
                    let ended = turn.ended_at.as_deref().unwrap_or("open");
                    let provider_turn = turn
                        .provider_turn_id
                        .as_deref()
                        .map(|id| format!(" provider-turn={id}"))
                        .unwrap_or_default();
                    let error = turn
                        .error
                        .as_deref()
                        .map(|error| {
                            let preview: String = error.chars().take(160).collect();
                            format!(" error={preview}")
                        })
                        .unwrap_or_default();
                    println!(
                        "turn {} {} {}/{} started={} ended={}{}{}",
                        turn.turn,
                        turn.phase.as_str(),
                        turn.provider,
                        turn.model.as_deref().unwrap_or("-"),
                        turn.started_at,
                        ended,
                        provider_turn,
                        error
                    );
                }
                if has_open {
                    println!("note: an open turn may be stale; use `baton status` for details");
                }
            }
            Ok(())
        }
        cli::Commands::Schedule { command } => run_schedule(&home, &cwd, command),
        cli::Commands::Queue {
            thread_id,
            clear,
            json,
        } => {
            let store = open_store(None)?;
            let thread = match thread_id.as_deref().or(cli.thread.as_deref()) {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no threads in this directory yet"))?,
            };
            if clear {
                store.clear_queued_messages(&thread.id)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": status::SCHEMA_VERSION,
                            "thread_id": thread.id,
                            "cleared": true,
                        }))?
                    );
                } else {
                    println!(
                        "thread: {} {}",
                        &thread.id[..8.min(thread.id.len())],
                        thread.title
                    );
                    println!("queue cleared");
                }
                return Ok(());
            }
            let queued = store.list_queued_messages(&thread.id)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": thread.id,
                        "count": queued.len(),
                        "messages": queued,
                    }))?
                );
                return Ok(());
            }
            println!(
                "thread: {} {}",
                &thread.id[..8.min(thread.id.len())],
                thread.title
            );
            if queued.is_empty() {
                println!("queue: empty");
            } else {
                println!("queue: {} waiting", queued.len());
                for (index, message) in queued.iter().enumerate() {
                    let preview: String = message
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(100)
                        .collect();
                    println!("{:>3}. {preview}", index + 1);
                }
            }
            Ok(())
        }
        cli::Commands::Doctor { json } => {
            let store = open_store(None)?;
            let report = doctor::build(&home, &cwd, &store)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&doctor::to_json(&report))?
                );
            } else {
                println!("{}", doctor::render(&report));
            }
            Ok(())
        }
        cli::Commands::Agents { all, json } => {
            let store = open_store(None)?;
            if all {
                if let Some(thread_id) = cli.thread.as_deref() {
                    anyhow::bail!("agents --all cannot be combined with -t {thread_id}; drop one");
                }
                let rows = store.list_all_subagents(200)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": status::SCHEMA_VERSION,
                            "subagents": rows.iter().map(|(title, row)| serde_json::json!({
                                "thread_title": title,
                                "thread_id": row.thread_id,
                                "turn": row.turn,
                                "provider": row.provider,
                                "call_id": row.call_id,
                                "name": row.name,
                                "detail": row.detail,
                                "effort": row.effort,
                                "status": row.status,
                                "started_at": row.started_at,
                                "finished_at": row.finished_at,
                            })).collect::<Vec<_>>(),
                        }))?
                    );
                } else if rows.is_empty() {
                    println!("no subagents recorded in any thread");
                } else {
                    println!("{} subagent(s) across every thread", rows.len());
                    for (title, row) in &rows {
                        let effort = row
                            .effort
                            .as_deref()
                            .filter(|effort| !effort.is_empty())
                            .map(|effort| format!("@{effort}"))
                            .unwrap_or_default();
                        println!(
                            "  {} | turn {:<3} {:<9} {}{} | {}{}",
                            sanitize::sanitize_terminal_text(title),
                            row.turn,
                            row.status,
                            sanitize::sanitize_terminal_text(&row.name),
                            effort,
                            row.detail
                                .as_deref()
                                .map(|detail| sanitize::sanitize_terminal_text(detail))
                                .unwrap_or_default(),
                            row.call_id
                                .as_deref()
                                .map(|id| format!(" | {id}"))
                                .unwrap_or_default()
                        );
                    }
                }
                return Ok(());
            }
            let Some(thread_id) = cli.thread.as_deref() else {
                anyhow::bail!(
                    "agents needs a thread id: baton agents -t <thread-id> [--json], or baton agents --all"
                );
            };
            let thread = resolve_thread(&store, thread_id)?;
            let rows = store.list_subagents(&thread.id)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": thread.id,
                        "subagents": rows.iter().map(|row| serde_json::json!({
                            "id": row.id,
                            "turn": row.turn,
                            "provider": row.provider,
                            "call_id": row.call_id,
                            "name": row.name,
                            "detail": row.detail,
                            "effort": row.effort,
                            "status": row.status,
                            "started_at": row.started_at,
                            "finished_at": row.finished_at,
                        })).collect::<Vec<_>>(),
                    }))?
                );
            } else if rows.is_empty() {
                println!(
                    "no subagents recorded for {}",
                    &thread.id[..8.min(thread.id.len())]
                );
            } else {
                println!(
                    "{} subagent(s) for {}",
                    rows.len(),
                    &thread.id[..8.min(thread.id.len())]
                );
                for row in &rows {
                    let effort = row
                        .effort
                        .as_deref()
                        .filter(|effort| !effort.is_empty())
                        .map(|effort| format!("@{effort}"))
                        .unwrap_or_default();
                    println!(
                        "  turn {:<3} {:<9} {}{} | {}{}",
                        row.turn,
                        row.status,
                        sanitize::sanitize_terminal_text(&row.name),
                        effort,
                        row.detail
                            .as_deref()
                            .map(|detail| sanitize::sanitize_terminal_text(detail))
                            .unwrap_or_default(),
                        row.call_id
                            .as_deref()
                            .map(|id| format!(" | {id}"))
                            .unwrap_or_default()
                    );
                }
            }
            Ok(())
        }
        cli::Commands::Registry {
            query,
            json,
            url,
            install,
        } => {
            let url = url.unwrap_or_else(|| acp_registry::DEFAULT_REGISTRY_URL.to_string());
            if let Some(id) = install {
                if !query.is_empty() {
                    anyhow::bail!(
                        "--install takes one registry id and cannot be combined with a search query"
                    );
                }
                let index = acp_registry::fetch(&url)?;
                let agent = index
                    .agents
                    .iter()
                    .find(|agent| agent.id == id)
                    .ok_or_else(|| anyhow::anyhow!("ACP Registry has no agent with id {id}"))?;
                if matches!(
                    agent.distribution,
                    acp_registry::Distribution::Npx { .. } | acp_registry::Distribution::Uvx { .. }
                ) {
                    anyhow::bail!(
                        "{id} is an npx or uvx agent; run `baton registry {id}` or use /switch, press s, and choose it"
                    );
                }
                let name = agent.config_name().map_err(anyhow::Error::msg)?;
                let installed = acp_registry::install_configured(agent, &home)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "schema_version": status::SCHEMA_VERSION,
                            "action": "install",
                            "id": agent.id,
                            "version": agent.version,
                            "target": installed.target,
                            "configured_agent": name,
                            "restart_required": true,
                            "program": installed.program,
                            "args": installed.args,
                            "env": installed.env,
                        }))?
                    );
                } else {
                    println!(
                        "installed {} {} for {}",
                        sanitize::sanitize_single_line(&agent.id),
                        sanitize::sanitize_single_line(&agent.version),
                        installed.target
                    );
                    println!(
                        "added agent {name}: {}",
                        sanitize::sanitize_single_line(&installed.program.display().to_string())
                    );
                    println!("restart Baton to load it");
                }
                return Ok(());
            }
            let index = acp_registry::fetch(&url)?;
            let query = query.join(" ");
            let limit = cli.limit.clamp(1, acp_registry::MAX_SEARCH_LIMIT);
            let agents = acp_registry::search(&index.agents, &query, limit);
            if json {
                let rows = agents
                    .iter()
                    .map(|agent| {
                        let command = agent.command();
                        serde_json::json!({
                            "id": agent.id,
                            "name": agent.name,
                            "version": agent.version,
                            "description": agent.description,
                            "distribution": agent.distribution.label(),
                            "importable": command.is_ok(),
                            "problem": command.as_ref().err(),
                            "command": command.as_ref().ok().map(|command| command.program.clone()),
                            "args": command.as_ref().ok().map(|command| command.args.clone()),
                            "env": command.as_ref().ok().map(|command| command.env.clone()),
                        })
                    })
                    .collect::<Vec<_>>();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "query": query,
                        "registry": {
                            "agents": index.agents.len(),
                            "skipped": index.skipped,
                        },
                        "matches": rows.len(),
                        "agents": rows,
                    }))?
                );
            } else {
                let query_label = if query.trim().is_empty() {
                    "(all)".to_string()
                } else {
                    format!("\"{}\"", sanitize::sanitize_single_line(&query))
                };
                println!(
                    "ACP Registry: {} agents, {} skipped | query {}",
                    index.agents.len(),
                    index.skipped,
                    query_label
                );
                if agents.is_empty() {
                    println!("no matching agents");
                }
                for agent in agents {
                    let name = sanitize::sanitize_single_line(&agent.name);
                    match agent.command() {
                        Ok(command) => {
                            let preview = std::iter::once(command.program.as_str())
                                .chain(command.args.iter().map(String::as_str))
                                .map(sanitize::sanitize_single_line)
                                .collect::<Vec<_>>()
                                .join(" ");
                            println!(
                                "  {:<24} {:<10} {:<7} {} | {}",
                                agent.id,
                                agent.version,
                                agent.distribution.label(),
                                name,
                                preview
                            );
                        }
                        Err(problem) => {
                            println!(
                                "  {:<24} {:<10} {:<7} {} | not importable: {}",
                                agent.id,
                                agent.version,
                                agent.distribution.label(),
                                name,
                                sanitize::sanitize_single_line(&problem)
                            );
                        }
                    }
                }
            }
            Ok(())
        }
        cli::Commands::Ps { json } => {
            let store = open_store(None)?;
            let rows = store.list_provider_processes()?;
            if json {
                let processes = rows
                    .iter()
                    .map(|row| {
                        let state = process::probe(row);
                        serde_json::json!({
                            "pid": row.pid,
                            "provider": row.provider.as_str(),
                            "port": row.port,
                            "cwd": row.cwd,
                            "owner_pid": row.owner_pid,
                            "owner_start": row.owner_start,
                            "host_id": row.host_id,
                            "owner_running": state.owner_running,
                            "process_alive": state.alive,
                            "command_matches": state.command_matches,
                            "process_start": state.process_start,
                            "start_matches": state.start_matches,
                            "command": state.command.unwrap_or_else(|| row.command.clone()),
                            "started_at": row.started_at,
                        })
                    })
                    .collect::<Vec<_>>();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "processes": processes,
                    }))?
                );
                return Ok(());
            }
            if rows.is_empty() {
                println!("no tracked provider processes");
                return Ok(());
            }
            println!(
                "{:<7} {:<11} {:<6} {:<8} COMMAND",
                "PID", "PROVIDER", "PORT", "OWNER"
            );
            for row in &rows {
                let state = process::probe(row);
                let status = if !state.alive {
                    "gone"
                } else if !state.owner_running {
                    "orphan"
                } else if state.command_matches && state.start_matches {
                    "live"
                } else {
                    "mismatch"
                };
                let port = row
                    .port
                    .map(|port| port.to_string())
                    .unwrap_or_else(|| "-".into());
                println!(
                    "{:<7} {:<11} {:<6} {:<8} {:<8} {}  {}",
                    row.pid,
                    row.provider,
                    port,
                    row.owner_pid,
                    status,
                    row.cwd,
                    state.command.as_deref().unwrap_or(&row.command)
                );
            }
            Ok(())
        }
        cli::Commands::Move { path, json } => {
            let requested = {
                let requested = Path::new(&path);
                if requested.is_absolute() {
                    requested.to_path_buf()
                } else {
                    cwd.join(requested)
                }
            };
            if !requested.exists() {
                anyhow::bail!("move target does not exist: {}", requested.display());
            }
            if !requested.is_dir() {
                anyhow::bail!("move target is not a directory: {}", requested.display());
            }
            let target = requested.canonicalize().map_err(|error| {
                anyhow::anyhow!("cannot resolve {}: {error}", requested.display())
            })?;
            let store = open_store(None)?;
            let thread = match cli.thread.as_deref() {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "no thread in this directory yet; start one or pass --thread"
                        )
                    })?,
            };
            if let Some(work) = store.thread_open_work(&thread.id)? {
                anyhow::bail!(
                    "cannot move thread {}: {}",
                    &thread.id[..8.min(thread.id.len())],
                    store::SubmitRefused(work)
                );
            }
            let current = Path::new(&thread.cwd)
                .canonicalize()
                .unwrap_or_else(|_| PathBuf::from(&thread.cwd));
            if target == current {
                anyhow::bail!("thread is already in {}", target.display());
            }
            let target = target.to_string_lossy().to_string();
            let cleared = store.move_thread_cwd(&thread.id, &target)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "thread_id": &thread.id,
                        "cwd": &target,
                        "cleared_sessions": cleared,
                    }))?
                );
            } else {
                println!(
                    "thread: {} {}",
                    &thread.id[..8.min(thread.id.len())],
                    thread.title
                );
                println!("moved to {target}");
                let sessions = if cleared == 1 {
                    "provider session"
                } else {
                    "provider sessions"
                };
                println!("cleared {cleared} {sessions}");
            }
            Ok(())
        }
        cli::Commands::Status { thread_id, json } => {
            let store = open_store(None)?;
            let thread = match thread_id.as_deref().or(cli.thread.as_deref()) {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => match store.list_threads_for_path(&cwd)?.into_iter().next() {
                    Some(thread) => thread,
                    None => {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&status::empty_json())?);
                        } else {
                            println!("no thread in this directory yet. Run baton to start one.");
                        }
                        return Ok(());
                    }
                },
            };
            let model = baton::provider_runtime::effective_thread_model(&store, &home, &thread)?;
            let turn_records = store.list_turn_records(&thread.id)?;
            let turn_count = turn_records.len();
            let latest_turn = turn_records
                .into_iter()
                .last()
                .map(|turn| status::TurnStatus {
                    turn: turn.turn,
                    phase: turn.phase,
                    started_at: turn.started_at,
                    ended_at: turn.ended_at,
                    error: turn.error,
                    provider_turn_id: turn.provider_turn_id,
                });
            let cooldown_reset =
                baton::profile_cooldown::thread_cooldown_until(&store, &home, &thread)?;
            let (last_error_class, usage_limit_reset_at) =
                status::failure_fields(latest_turn.as_ref(), cooldown_reset.as_deref());
            let usage_rows = store.list_usage(Some(&thread.id))?;
            let usage = if usage_rows.is_empty() {
                None
            } else {
                Some(format_usage_line(&sum_usage(&usage_rows)))
            };
            let report = status::ThreadStatus {
                thread_id: thread.id.clone(),
                title: thread.title.clone(),
                provider: thread.provider_key.clone(),
                model,
                reasoning_effort: thread.reasoning_effort.clone(),
                permission_mode: thread.permission_mode,
                session_mode: thread.session_mode,
                goal: thread.goal.clone(),
                goal_status: thread.goal_status,
                goal_checks: thread.goal_checks,
                goal_last_check: thread.goal_last_check.clone(),
                latest_turn,
                last_error_class: last_error_class.map(str::to_string),
                usage_limit_reset_at,
                turn_count,
                queued: store.list_queued_messages(&thread.id)?,
                usage,
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status::to_json(&report))?
                );
            } else {
                println!("{}", status::render(&report));
            }
            Ok(())
        }
        cli::Commands::Resume { fork, print, force } => {
            let store = open_store(None)?;
            let thread = match &cli.thread {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(&cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no threads in this directory yet"))?,
            };
            let latest_phase = store
                .list_turn_records(&thread.id)?
                .into_iter()
                .last()
                .map(|turn| turn.phase);
            resume::ensure_no_open_turn(latest_phase, force)?;
            let provider = match cli.provider.as_deref() {
                Some(value) => ProviderId::parse(value)
                    .ok_or_else(|| anyhow::anyhow!("unknown provider {value}"))?,
                None => thread.current_provider,
            };
            let session = match store.get_provider_session(&thread.id, provider)? {
                Some(session) => session,
                None => {
                    let short = &thread.id[..8.min(thread.id.len())];
                    if cli.provider.is_none() && thread.provider_key.builtin().is_none() {
                        anyhow::bail!(
                            "thread {short} runs {}; baton resume opens a built-in harness session. Open this thread with baton chat -t {short}",
                            thread.provider_key
                        );
                    }
                    let available = store
                        .list_provider_sessions(&thread.id)?
                        .into_iter()
                        .map(|session| session.provider.to_string())
                        .collect::<Vec<_>>();
                    let suffix = if available.is_empty() {
                        "it has no native sessions yet".to_string()
                    } else {
                        format!("available sessions: {}", available.join(", "))
                    };
                    anyhow::bail!(
                        "thread {} has no {} session; {suffix}",
                        &thread.id[..8.min(thread.id.len())],
                        provider
                    );
                }
            };
            let pin = store.thread_effective_profile(&thread.id, provider)?;
            let provider_config = config::resolve_provider_config_pinned(
                provider,
                &home,
                Path::new(&thread.cwd),
                None,
                None,
                None,
                pin.as_deref(),
            );
            crate::provider_runtime::ensure_session_profile(provider, &session, &provider_config)?;
            let codex_home = paths::codex_global_home();
            if print {
                // Marker-only: never call provider_auth_env here, so a lazy
                // apiKeyCommand cannot run for a command that only prints.
                let flags = config::codex_profile_spawn_flags(&codex_home, &provider_config)?;
                let command = resume::build_with_codex_flags(
                    provider,
                    &session.native_session_id,
                    fork,
                    &flags,
                )?;
                println!("{}", command.shell_line());
                return Ok(());
            }
            let auth_env = config::provider_auth_env(&provider_config);
            if provider == ProviderId::Codex {
                // A worker thread is archived after its last turn; restore it
                // before the native CLI opens it. The rollout path names the
                // exact Codex home the session was written to. A live thread
                // has no archived rollout, so the check avoids an extra Codex
                // process.
                orchestrate::cancel_codex_thread_archive(&session.native_session_id);
                let resume_codex_home =
                    orchestrate::codex_home_for_config(&provider_config, &session);
                if orchestrate::codex_thread_rollout_is_archived(
                    &resume_codex_home,
                    &session.native_session_id,
                ) {
                    let _ = orchestrate::unarchive_codex_thread(
                        &home,
                        &resume_codex_home,
                        &session.native_session_id,
                    );
                }
            }
            let flags = config::codex_profile_spawn_flags_for(&codex_home, &auth_env)?;
            let command =
                resume::build_with_codex_flags(provider, &session.native_session_id, fork, &flags)?;
            let mut process = std::process::Command::new(&command.program);
            process.args(&command.args).current_dir(&thread.cwd);
            for (key, value) in auth_env {
                process.env(key, value);
            }
            let status = process
                .status()
                .map_err(|error| anyhow::anyhow!("cannot run {}: {error}", command.program))?;
            if !status.success() {
                anyhow::bail!("{} exited with {status}", command.program);
            }
            Ok(())
        }
        cli::Commands::Auth { provider, mode } => {
            let resolved = resolve_config(&home, &cwd);
            match (provider, mode) {
                (None, _) => {
                    for provider in ProviderId::all() {
                        println!(
                            "{:<12} {}",
                            provider,
                            config::describe_auth_with_profile(resolved.for_provider(*provider))
                        );
                    }
                }
                (Some(provider), Some(mode)) => {
                    let expected = ProviderId::all()
                        .iter()
                        .map(|provider| provider.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let provider = ProviderId::parse(&provider).ok_or_else(|| {
                        anyhow::anyhow!("unknown provider {provider}, expected one of {expected}")
                    })?;
                    let mode = config::AuthMode::parse(&mode).ok_or_else(|| {
                        anyhow::anyhow!("unknown auth mode {mode}, expected subscription or api")
                    })?;
                    let provider_config = resolved.for_provider(provider);
                    if mode == config::AuthMode::Api
                        && !config::api_credentials_present(provider_config)
                    {
                        anyhow::bail!(
                            "no API key configured for {provider}. Set {} in the environment, the harness config, or {}/config.json first, or run /auth {provider} api in the TUI.",
                            provider_config.api_key_env_name,
                            home.display()
                        );
                    }
                    if mode == config::AuthMode::Api && !config::api_recipe_ready(provider_config) {
                        anyhow::bail!(
                            "the saved recipe for {provider} is missing its endpoint. Run `/auth {provider} api` in the TUI and finish the form."
                        );
                    }
                    config::update_config_file(&home, true, |file| {
                        config::set_provider_mode(file, provider, mode);
                        Ok(())
                    })?;
                    println!("{provider} billing set to {}", mode.as_str());
                    if mode == config::AuthMode::Subscription {
                        // An interactive shell gets the same browser handoff
                        // as `/auth`. A script keeps the printed hint instead
                        // of waiting on a login it did not ask for.
                        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                            run_provider_login(&home, provider)?;
                        } else {
                            println!(
                                "sign in from the TUI with /auth {provider} subscription, or run: baton login {provider}"
                            );
                        }
                    }
                }
                (Some(provider), None) => {
                    let parsed = ProviderId::parse(&provider)
                        .ok_or_else(|| anyhow::anyhow!("unknown provider {provider}, expected claude, codex, cursor, grok, opencode, or antigravity"))?;
                    println!(
                        "{provider}: {}",
                        config::describe_auth_with_profile(resolved.for_provider(parsed))
                    );
                }
            }
            Ok(())
        }
    }
}

/// Runs the provider's own sign-in. Each harness opens its browser flow when
/// the login needs one; Antigravity answers an ACP `authenticate` request.
fn run_provider_login(home: &Path, provider: ProviderId) -> Result<()> {
    let Some(command) = cli::login_command(provider) else {
        println!("{}", baton::antigravity_profile::login(home)?);
        return Ok(());
    };
    println!("running: {}", command.join(" "));
    let mut child = std::process::Command::new(command[0]);
    child.args(&command[1..]);
    for name in cli::login_env_removals(provider) {
        child.env_remove(name);
    }
    let status = child
        .status()
        .map_err(|error| anyhow::anyhow!("cannot run {}: {error}", command.join(" ")))?;
    if !status.success() {
        anyhow::bail!("{} failed with {status}", command.join(" "));
    }
    Ok(())
}

/// Runs the provider's own sign-out. Antigravity has no CLI command, so its
/// isolated token files are removed directly.
fn run_provider_logout(home: &Path, provider: ProviderId) -> Result<()> {
    let Some(command) = cli::logout_command(provider) else {
        println!("{}", baton::antigravity_profile::logout(home)?);
        return Ok(());
    };
    println!("running: {}", command.join(" "));
    let status = std::process::Command::new(command[0])
        .args(&command[1..])
        .status()
        .map_err(|error| anyhow::anyhow!("cannot run {}: {error}", command.join(" ")))?;
    if !status.success() {
        anyhow::bail!("{} failed with {status}", command.join(" "));
    }
    Ok(())
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    if let Err(error) = writeln!(output, "{text}").and_then(|()| output.flush()) {
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(error.into());
    }
    Ok(())
}

fn tool_progress_marker(exit_code: Option<i64>, declined: bool) -> &'static str {
    if declined {
        "⊘"
    } else if exit_code.unwrap_or(0) == 0 {
        "✓"
    } else {
        "✗"
    }
}

fn print_file_paths(paths: &[String]) -> Result<()> {
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    for path in paths {
        if let Err(error) = writeln!(output, "{path}") {
            if error.kind() == std::io::ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(error.into());
        }
    }
    if let Err(error) = output.flush() {
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(error.into());
    }
    Ok(())
}

fn run_bench(home: &Path, started: Instant, target: &str, json: bool, repeat: u32) -> Result<()> {
    if target != "startup" {
        anyhow::bail!("unknown bench target \"{target}\"; only startup is available");
    }
    let repeat = repeat.max(1);
    let mut samples = Vec::new();
    for _ in 0..repeat {
        let iteration = Instant::now();
        let phase = Instant::now();
        config::validate_provider_overrides(home)?;
        let config_ms = phase.elapsed().as_secs_f64() * 1000.0;

        let phase = Instant::now();
        let store = open_store(None)?;
        let store_ms = phase.elapsed().as_secs_f64() * 1000.0;

        let phase = Instant::now();
        let _ = process::reap_orphans(&store)?;
        let reap_ms = phase.elapsed().as_secs_f64() * 1000.0;

        let phase = Instant::now();
        let threads = store.list_threads(None)?;
        if let Some(thread) = threads.first() {
            let _ = store.list_messages(&thread.id)?;
        }
        let hydrate_ms = phase.elapsed().as_secs_f64() * 1000.0;

        samples.push(serde_json::json!({
            "config_ms": config_ms,
            "store_ms": store_ms,
            "reap_ms": reap_ms,
            "hydrate_ms": hydrate_ms,
            "total_ms": iteration.elapsed().as_secs_f64() * 1000.0,
            "threads": threads.len(),
        }));
    }
    let median = |key: &str| -> f64 {
        let mut values: Vec<f64> = samples
            .iter()
            .filter_map(|sample| sample.get(key).and_then(serde_json::Value::as_f64))
            .collect();
        values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        match values.len() {
            0 => 0.0,
            len if len % 2 == 1 => values[len / 2],
            len => (values[len / 2 - 1] + values[len / 2]) / 2.0,
        }
    };
    let process_ms = started.elapsed().as_secs_f64() * 1000.0;
    if json {
        let summary = serde_json::json!({
            "target": "startup",
            "repeat": repeat,
            "process_ms": process_ms,
            "samples": samples,
            "median_ms": {
                "config": median("config_ms"),
                "store": median("store_ms"),
                "reap": median("reap_ms"),
                "hydrate": median("hydrate_ms"),
                "total": median("total_ms"),
            },
        });
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        println!(
            "startup over {repeat} run(s): config {:.1} ms, store {:.1} ms, reap {:.1} ms, hydrate {:.1} ms, per-run total {:.1} ms, process {:.1} ms",
            median("config_ms"),
            median("store_ms"),
            median("reap_ms"),
            median("hydrate_ms"),
            median("total_ms"),
            process_ms,
        );
    }
    Ok(())
}

fn open_store(host_id: Option<&str>) -> Result<BatonStore> {
    BatonStore::open_client(&paths::baton_db_path(), host_id)
}

fn run_schedule(home: &Path, cwd: &Path, command: cli::ScheduleCommand) -> Result<()> {
    let store = open_store(None)?;
    match command {
        cli::ScheduleCommand::Add {
            cron,
            prompt,
            thread,
            json,
        } => {
            let expression = schedule::parse(&cron)?;
            let next = schedule::next_after_in(&expression, chrono::Local::now())?;
            let next_run_at = next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let thread = match thread.as_deref() {
                Some(thread_id) => resolve_thread(&store, thread_id)?,
                None => store
                    .list_threads_for_path(cwd)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        anyhow::anyhow!("no threads in this directory; start one or pass --thread")
                    })?,
            };
            let row = store.add_schedule(&thread.id, &prompt, &cron, &next_run_at)?;
            let audit = cli_audit_event(
                home,
                audit::AuditAction::ScheduleAdd,
                Some(&row.id),
                serde_json::json!({
                    "thread_id": thread.id,
                    "expression": cron,
                    "next_run_at": next_run_at,
                }),
            )?;
            store.append_audit_event(&audit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "id": row.id,
                        "thread_id": thread.id,
                        "expression": row.expression,
                        "next_run_at": row.next_run_at,
                    }))?
                );
            } else {
                println!(
                    "schedule {} | thread {} | next {} | {}",
                    &row.id[..8.min(row.id.len())],
                    &thread.id[..8.min(thread.id.len())],
                    row.next_run_at,
                    row.expression
                );
            }
        }
        cli::ScheduleCommand::List { json } => {
            let schedules = store.list_schedules()?;
            if json {
                let rows: Vec<serde_json::Value> = schedules
                    .iter()
                    .map(|row| {
                        serde_json::json!({
                            "id": row.id,
                            "thread_id": row.thread_id,
                            "prompt": row.prompt,
                            "expression": row.expression,
                            "next_run_at": row.next_run_at,
                            "last_run_at": row.last_run_at,
                            "enabled": row.enabled,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "schedules": rows,
                    }))?
                );
            } else if schedules.is_empty() {
                println!("schedules: empty");
            } else {
                for row in schedules {
                    let prompt: String = row.prompt.chars().take(60).collect();
                    println!(
                        "{}  next {}  thread {}  {}  {}",
                        &row.id[..8.min(row.id.len())],
                        row.next_run_at,
                        &row.thread_id[..8.min(row.thread_id.len())],
                        row.expression,
                        prompt
                    );
                }
            }
        }
        cli::ScheduleCommand::Remove { id, json } => {
            let row = resolve_schedule(&store, &id)?;
            store.remove_schedule(&row.id)?;
            let audit = cli_audit_event(
                home,
                audit::AuditAction::ScheduleRemove,
                Some(&row.id),
                serde_json::json!({ "thread_id": row.thread_id }),
            )?;
            store.append_audit_event(&audit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "id": row.id,
                        "removed": true,
                    }))?
                );
            } else {
                println!("schedule {} removed", &row.id[..8.min(row.id.len())]);
            }
        }
        cli::ScheduleCommand::Pause { id, json } => {
            let row = resolve_schedule(&store, &id)?;
            let changed = store.pause_schedule(&row.id)?;
            if changed {
                let audit = cli_audit_event(
                    home,
                    audit::AuditAction::SchedulePause,
                    Some(&row.id),
                    serde_json::json!({
                        "thread_id": row.thread_id,
                        "expression": row.expression,
                    }),
                )?;
                store.append_audit_event(&audit)?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "id": row.id,
                        "paused": true,
                        "changed": changed,
                    }))?
                );
            } else if changed {
                println!("schedule {} paused", &row.id[..8.min(row.id.len())]);
            } else {
                println!(
                    "schedule {} is already paused",
                    &row.id[..8.min(row.id.len())]
                );
            }
        }
        cli::ScheduleCommand::Resume { id, json } => {
            let row = resolve_schedule(&store, &id)?;
            let changed = if row.enabled {
                false
            } else {
                let expression = schedule::parse(&row.expression)?;
                let next = schedule::next_after_in(&expression, chrono::Local::now())?;
                let next_run_at = next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                if store.resume_schedule(&row.id, &next_run_at)? {
                    let audit = cli_audit_event(
                        home,
                        audit::AuditAction::ScheduleResume,
                        Some(&row.id),
                        serde_json::json!({
                            "thread_id": row.thread_id,
                            "expression": row.expression,
                            "next_run_at": next_run_at,
                        }),
                    )?;
                    store.append_audit_event(&audit)?;
                    true
                } else {
                    false
                }
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "id": row.id,
                        "paused": false,
                        "changed": changed,
                    }))?
                );
            } else if changed {
                println!("schedule {} resumed", &row.id[..8.min(row.id.len())]);
            } else {
                println!(
                    "schedule {} is already running",
                    &row.id[..8.min(row.id.len())]
                );
            }
        }
    }
    Ok(())
}

fn resolve_schedule(store: &BatonStore, id: &str) -> Result<store::ScheduleRow> {
    let matches: Vec<store::ScheduleRow> = store
        .list_schedules()?
        .into_iter()
        .filter(|row| row.id.starts_with(id))
        .collect();
    match matches.as_slice() {
        [] => anyhow::bail!("no schedule matches {id}"),
        [row] => Ok(row.clone()),
        _ => anyhow::bail!("schedule prefix {id} is ambiguous"),
    }
}

fn run_runs(command: cli::RunCommand, cwd: &Path) -> Result<()> {
    match command {
        cli::RunCommand::Wait {
            run_id,
            timeout_seconds,
            json,
        } => wait_run(&run_id, timeout_seconds, json, cwd),
        cli::RunCommand::Settle {
            run_id,
            status,
            force,
            json,
        } => settle_run(&run_id, status, force, json),
    }
}

fn wait_run(run_id: &str, timeout_seconds: u64, json: bool, cwd: &Path) -> Result<()> {
    if !(1..=3600).contains(&timeout_seconds) {
        anyhow::bail!("timeout_seconds must be between 1 and 3600");
    }
    // A waiter must not claim the store. Opening it read-only lets the run's
    // owner keep writing while this process polls, and avoids blocking a TUI
    // or host for the whole timeout.
    let store = BatonStore::open_read_only(&paths::baton_db_path())?;
    let mut resolved = orchestrate::resolve_run_id_opt(&store, run_id)?;
    let display_id = resolved.as_deref().unwrap_or(run_id);
    let short: String = display_id.chars().take(8).collect();
    if json {
        // Keep stdout as one JSON object; a watcher can use this line as a
        // readiness signal before it settles the run.
        eprintln!("waiting for run {short}");
    } else {
        println!("waiting for run {short} ...");
    }
    let timeout = std::time::Duration::from_secs(timeout_seconds);
    let started = std::time::Instant::now();
    loop {
        if resolved.is_none() {
            resolved = orchestrate::resolve_run_id_opt(&store, run_id)?;
        }
        let run = match &resolved {
            Some(id) => Some(
                store
                    .find_orchestration_runs(id)?
                    .into_iter()
                    .find(|run| run.id == *id)
                    .ok_or_else(|| anyhow::anyhow!("run {id} disappeared"))?,
            ),
            None => None,
        };
        let status = run
            .as_ref()
            .map(|run| run.status.clone())
            .unwrap_or_else(|| "starting".to_string());
        let settled = status != "running" && run.is_some();
        let remaining = timeout.saturating_sub(started.elapsed());
        if settled || remaining.is_zero() {
            let full_id = resolved.clone().unwrap_or_else(|| run_id.to_string());
            let report = if settled {
                Some(orchestrate::report_from_rows(&store, cwd, &full_id)?)
            } else {
                None
            };
            if json {
                let mut value = match &report {
                    Some(report) => orchestrate::to_json(report),
                    None => serde_json::json!({
                        "schema_version": orchestrate::SCHEMA_VERSION,
                        "run_id": full_id,
                        "status": status,
                        "timed_out": true,
                    }),
                };
                if settled {
                    value["timed_out"] = serde_json::json!(false);
                }
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if let Some(report) = &report {
                let short: String = full_id.chars().take(8).collect();
                println!("run {short}  {}", report.status);
                println!("goal: {}", report.goal);
                if let Some(summary) = report.summary.as_deref() {
                    println!("summary: {summary}");
                }
                for task in &report.tasks {
                    println!(
                        "  {}  {:<9}  {}/{}  {}",
                        task.id, task.status, task.provider, task.model, task.title
                    );
                }
            } else {
                let short: String = full_id.chars().take(8).collect();
                println!("run {short}  {status}; timed out after {timeout_seconds}s");
            }
            if !settled {
                std::process::exit(1);
            }
            return Ok(());
        }
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(200)));
    }
}
/// One CLI-originated audit event. The environment is created on demand, so a
/// first write still records a real installation id.
fn cli_audit_event(
    home: &Path,
    action: audit::AuditAction,
    target: Option<&str>,
    payload: serde_json::Value,
) -> Result<store::NewAuditEvent> {
    audit::event(
        audit::LOCAL_CLI_ACTOR,
        &claim::ensure_installation_id(home)?,
        target,
        None,
        action,
        &payload,
    )
}

fn settle_run(run_id: &str, status: cli::RunStatus, force: bool, json: bool) -> Result<()> {
    let verdict = status.verdict();
    let store = open_store(None)?;
    let run_id = orchestrate::resolve_run_id(&store, run_id)?;
    let audit = cli_audit_event(
        &paths::baton_home(),
        audit::AuditAction::OrchestrationSettle,
        Some(&run_id),
        serde_json::json!({
            "run_id": run_id,
            "verdict": verdict.as_str(),
            "forced": force,
        }),
    )?;
    let settlement = store.settle_orchestration_run_with_audit(&run_id, verdict, force, &audit)?;
    let short = &run_id[..8.min(run_id.len())];
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": orchestrate::SCHEMA_VERSION,
                "run_id": run_id,
                "status": verdict.as_str(),
                "tasks_settled": settlement.tasks,
                "turns_settled": settlement.turns,
                "forced": force,
            }))?
        );
    } else if verdict == store::RunVerdict::Completed {
        println!("settled run {short} as completed; every task was completed and no turn was open");
    } else {
        println!("settled run {short} as {}", verdict.as_str());
        println!(
            "closed {} open task(s) and settled {} open turn(s)",
            settlement.tasks, settlement.turns
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_attach(
    home: &Path,
    url: Option<String>,
    json: bool,
    thread: Option<String>,
    threads: bool,
    trust: Option<String>,
    request_trust: Option<String>,
    retry: Option<i64>,
    messages: bool,
    after: i64,
    limit: usize,
    follow: bool,
    submit: Option<String>,
    approvals: bool,
    respond: Option<String>,
    choice: Option<String>,
    questions: bool,
    answer: Option<String>,
    answers: Option<String>,
    queue: bool,
    delete_queue: Option<i64>,
    idempotency_key: Option<String>,
) -> Result<()> {
    let Some(url) = url else {
        anyhow::bail!("attach needs --url from the host terminal pair command");
    };
    let credential = attach::parse_pairing_url(&url)?;
    drop(url);
    if follow && json {
        anyhow::bail!("--follow cannot be combined with --json");
    }
    if after < 0 {
        anyhow::bail!("--after must be a non-negative message id");
    }
    if !(1..=200).contains(&limit) {
        anyhow::bail!("--limit must be between 1 and 200");
    }
    if idempotency_key.is_some()
        && submit.is_none()
        && respond.is_none()
        && answer.is_none()
        && retry.is_none()
        && delete_queue.is_none()
    {
        anyhow::bail!(
            "--idempotency-key needs --submit, --retry, --respond, --answer, or --delete-queue"
        );
    }
    if let Some(project) = trust {
        let trusted = attach::trust(home, &credential, &project, attach::ATTACH_TIMEOUT)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&trusted)?);
        } else {
            println!(
                "trusted {} | config {}",
                sanitize::sanitize_single_line(&project),
                trusted
                    .get("config_sha256")
                    .and_then(|digest| digest.as_str())
                    .map(|digest| &digest[..8.min(digest.len())])
                    .unwrap_or("unknown")
            );
        }
        return Ok(());
    }
    if let Some(project) = request_trust {
        let queued = attach::request_trust(home, &credential, &project, attach::ATTACH_TIMEOUT)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&queued)?);
        } else {
            let id = queued
                .get("id")
                .and_then(|id| id.as_i64())
                .map(|id| id.to_string())
                .unwrap_or_else(|| "unknown".into());
            let verb = if queued
                .get("requested")
                .and_then(|requested| requested.as_bool())
                == Some(false)
            {
                "already pending"
            } else {
                "queued"
            };
            println!(
                "{verb} trust request {id} for {} | approve or deny it in the host TUI with /trust",
                sanitize::sanitize_single_line(&project)
            );
        }
        return Ok(());
    }
    if threads {
        let listed = attach::query_threads(home, &credential, attach::ATTACH_TIMEOUT)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&listed.json())?);
        } else {
            print!("{}", listed.text());
        }
        return Ok(());
    }
    if let Some(turn) = retry {
        if turn < 1 {
            anyhow::bail!("--retry needs a turn of at least 1");
        }
        let thread = thread
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("--retry needs --thread"))?;
        let key = idempotency_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let retried = attach::retry(
            home,
            &credential,
            thread,
            turn,
            &key,
            attach::ATTACH_TIMEOUT,
        )?;
        if json {
            println!("{}", serde_json::to_string_pretty(&retried.json())?);
        } else {
            println!(
                "retried turn {} on thread {} | {}{}",
                retried.turn,
                sanitize::sanitize_single_line(&retried.thread_id),
                if retried.accepted {
                    "accepted"
                } else {
                    "refused"
                },
                if retried.replayed { " | replayed" } else { "" }
            );
        }
        return Ok(());
    }
    if queue {
        let thread = thread
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("--queue needs --thread"))?;
        let listed = attach::query_queue(home, &credential, thread, attach::ATTACH_TIMEOUT)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&listed.json())?);
        } else {
            print!("{}", listed.text());
        }
        return Ok(());
    }
    if let Some(queue_id) = delete_queue {
        if queue_id < 1 {
            anyhow::bail!("--delete-queue needs an id of at least 1");
        }
        let thread = thread
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("--delete-queue needs --thread"))?;
        let key = idempotency_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let deleted = attach::delete_queued_message(
            home,
            &credential,
            thread,
            queue_id,
            &key,
            attach::ATTACH_TIMEOUT,
        )?;
        if deleted.thread_id != thread {
            anyhow::bail!(
                "host deleted queue item for thread {}, not {thread}",
                deleted.thread_id
            );
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&deleted.json())?);
        } else {
            println!(
                "deleted queue {} on {}{}",
                deleted.queue_id,
                sanitize::sanitize_single_line(&deleted.thread_id),
                if deleted.replayed { " | replayed" } else { "" }
            );
        }
        return Ok(());
    }
    if approvals {
        let pending =
            attach::query_approvals(home, &credential, thread.as_deref(), attach::ATTACH_TIMEOUT)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&pending.json())?);
        } else {
            print!("{}", pending.text());
        }
        return Ok(());
    }
    if questions {
        let pending =
            attach::query_questions(home, &credential, thread.as_deref(), attach::ATTACH_TIMEOUT)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&pending.json())?);
        } else {
            print!("{}", pending.text());
        }
        return Ok(());
    }
    if let Some(request) = answer {
        if messages || follow || after != 0 {
            anyhow::bail!("--answer cannot be combined with --messages, --follow, or --after");
        }
        let answers = parse_answers(answers)?;
        let key = idempotency_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let answered = attach::answer_questions(
            home,
            &credential,
            &request,
            &answers,
            &key,
            attach::ATTACH_TIMEOUT,
        )?;
        if let Some(thread) = thread.as_deref() {
            if answered.thread_id != thread {
                anyhow::bail!(
                    "host answered question for thread {}, not {thread}",
                    answered.thread_id
                );
            }
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&answered.json())?);
        } else {
            println!(
                "answered {} | question {} | {} prompt(s){}",
                sanitize::sanitize_single_line(&answered.thread_id),
                sanitize::sanitize_single_line(&answered.request_id),
                answered.prompts,
                if answered.replayed { " | replayed" } else { "" }
            );
        }
        return Ok(());
    }
    if let Some(request) = respond {
        if messages || follow || after != 0 {
            anyhow::bail!("--respond cannot be combined with --messages, --follow, or --after");
        }
        let choice = choice.ok_or_else(|| anyhow::anyhow!("--respond needs --choice"))?;
        let key = idempotency_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let answer = attach::respond(
            home,
            &credential,
            &request,
            &choice,
            &key,
            attach::ATTACH_TIMEOUT,
        )?;
        if let Some(thread) = thread.as_deref() {
            if answer.thread_id != thread {
                anyhow::bail!(
                    "host answered approval for thread {}, not {thread}",
                    answer.thread_id
                );
            }
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&answer.json())?);
        } else {
            println!(
                "answered {} | request {} | {}{}",
                sanitize::sanitize_single_line(&answer.thread_id),
                sanitize::sanitize_single_line(&answer.request_id),
                sanitize::sanitize_single_line(&answer.decision),
                if answer.replayed { " | replayed" } else { "" }
            );
        }
        return Ok(());
    }
    let Some(thread) = thread else {
        if messages || follow || after != 0 || submit.is_some() {
            anyhow::bail!("--thread is needed for --messages, --after, --follow, or --submit");
        }
        let status = attach::query_status(home, &credential, attach::ATTACH_TIMEOUT)?;
        print_attach_status(&status, json);
        return Ok(());
    };
    if let Some(submit) = submit {
        if messages || follow || after != 0 {
            anyhow::bail!("--submit cannot be combined with --messages, --follow, or --after");
        }
        let key = idempotency_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let accepted = attach::submit(
            home,
            &credential,
            &thread,
            &submit,
            &key,
            attach::ATTACH_TIMEOUT,
        )?;
        if json {
            println!("{}", serde_json::to_string_pretty(&accepted.json())?);
        } else {
            if accepted.answered {
                println!(
                    "answered {} in {} | {}{}",
                    accepted.request_id.as_deref().unwrap_or("question"),
                    accepted.thread_id,
                    if accepted.accepted {
                        "accepted"
                    } else {
                        "refused"
                    },
                    if accepted.replayed { " | replayed" } else { "" }
                );
            } else {
                println!(
                    "submitted to {} | {}{}",
                    accepted.thread_id,
                    if accepted.accepted {
                        "accepted"
                    } else {
                        "refused"
                    },
                    if accepted.replayed { " | replayed" } else { "" }
                );
            }
        }
        return Ok(());
    }
    if !messages && !follow {
        let status =
            attach::query_thread_status(home, &credential, &thread, attach::ATTACH_TIMEOUT)?;
        print_attach_status(&status, json);
        return Ok(());
    }
    if json {
        let page = attach::query_messages(
            home,
            &credential,
            &thread,
            after,
            limit,
            attach::ATTACH_TIMEOUT,
        )?;
        println!("{}", serde_json::to_string_pretty(&page.json())?);
        return Ok(());
    }
    let mut cursor = after;
    let mut idle_pages = 0;
    let mut live_seen: Option<String> = None;
    loop {
        let page = attach::query_messages(
            home,
            &credential,
            &thread,
            cursor,
            limit,
            attach::ATTACH_TIMEOUT,
        )?;
        for message in &page.messages {
            let role = sanitize::sanitize_single_line(&message.role);
            let text = sanitize::sanitize_terminal_text(&message.text);
            let model = message
                .model
                .as_deref()
                .map(sanitize::sanitize_single_line)
                .unwrap_or_else(|| "default".to_string());
            let provider = message
                .provider
                .as_deref()
                .map(sanitize::sanitize_single_line)
                .unwrap_or_else(|| "-".to_string());
            println!(
                "#{} turn {} {role} ({provider}/{model})",
                message.id, message.turn
            );
            for line in text.lines() {
                println!("  {line}");
            }
        }
        if let Some(live) = &page.live {
            let changed = live_seen.as_deref() != Some(live.text.as_str());
            if !follow || changed {
                let provider = live
                    .provider
                    .as_deref()
                    .map(sanitize::sanitize_single_line)
                    .unwrap_or_else(|| "-".to_string());
                let model = live
                    .model
                    .as_deref()
                    .map(sanitize::sanitize_single_line)
                    .unwrap_or_else(|| "default".to_string());
                println!("streaming turn {} ({provider}/{model})", live.turn);
                let text = sanitize::sanitize_terminal_text(&live.text);
                for line in text.lines() {
                    println!("  {line}");
                }
            }
            live_seen = Some(live.text.clone());
        } else {
            live_seen = None;
        }
        cursor = page.cursor;
        if !follow {
            println!("cursor {cursor} | running turns {}", page.running_turns);
            break;
        }
        if page.messages.is_empty() && page.running_turns == 0 {
            idle_pages += 1;
            if idle_pages >= 2 {
                println!("cursor {cursor} | idle");
                break;
            }
        } else {
            idle_pages = 0;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(())
}

fn print_attach_status(status: &attach::AttachStatus, json: bool) {
    if json {
        if let Ok(text) = serde_json::to_string_pretty(&status.json()) {
            println!("{text}");
        }
        return;
    }
    println!("scope: {}", status.scope);
    println!("threads: {}", status.threads);
    println!("running turns: {}", status.running_turns);
}

fn run_audit(command: cli::AuditCommand) -> Result<()> {
    match command {
        cli::AuditCommand::List { limit, json } => list_audit(limit, json),
    }
}

fn list_audit(limit: usize, json: bool) -> Result<()> {
    if limit == 0 || limit > 1000 {
        anyhow::bail!("--limit must be between 1 and 1000");
    }
    let path = paths::baton_db_path();
    let events = if path.exists() {
        let store = BatonStore::open_read_only(&path)?;
        audit::list(&store, limit)?
    } else {
        Vec::new()
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": status::SCHEMA_VERSION,
                "events": events.iter().map(audit_event_json).collect::<Vec<_>>(),
            }))?
        );
        return Ok(());
    }
    if events.is_empty() {
        println!("no audit events yet");
        return Ok(());
    }
    println!("audit events, newest first:");
    for event in &events {
        let action = sanitize::sanitize_single_line(&event.action);
        let result = sanitize::sanitize_single_line(&event.result);
        let scope = sanitize::sanitize_single_line(&event.scope);
        let confirmation = sanitize::sanitize_single_line(&event.confirmation);
        let actor = sanitize::sanitize_single_line(&event.actor);
        let environment = sanitize::sanitize_single_line(&event.environment);
        let retention = sanitize::sanitize_single_line(&event.retention);
        let created_at = sanitize::sanitize_single_line(&event.created_at);
        let digest = sanitize::sanitize_single_line(&event.payload_digest);
        println!(
            "#{} {} {} {} scope={} confirmation={}",
            event.id, created_at, action, result, scope, confirmation
        );
        println!("   actor={actor} environment={environment} retention={retention}");
        if let Some(target) = &event.target {
            println!("   target={}", sanitize::sanitize_single_line(target));
        }
        if let Some(thread) = &event.thread_id {
            println!("   thread={}", sanitize::sanitize_single_line(thread));
        }
        if let Some(metadata) = &event.metadata {
            println!("   metadata={}", sanitize::sanitize_single_line(metadata));
        }
        println!("   digest={digest}");
    }
    Ok(())
}

fn audit_event_json(event: &store::AuditEventRow) -> serde_json::Value {
    serde_json::json!({
        "id": event.id,
        "actor": event.actor,
        "environment": event.environment,
        "target": event.target,
        "thread_id": event.thread_id,
        "action": event.action,
        "scope": event.scope,
        "confirmation": event.confirmation,
        "payload_digest": event.payload_digest,
        "result": event.result,
        "created_at": event.created_at,
        "retention": event.retention,
        "metadata": event.metadata,
    })
}

fn project_root_for_add(path: PathBuf, cwd: &Path) -> Result<PathBuf> {
    let requested = if path.is_absolute() {
        path
    } else {
        cwd.join(&path)
    };
    baton::projects::add_root(&requested)
}

fn project_root_for_remove(path: PathBuf, cwd: &Path) -> PathBuf {
    let requested = if path.is_absolute() {
        path
    } else {
        cwd.join(&path)
    };
    let requested = std::path::absolute(&requested).unwrap_or(requested);
    let resolved = requested.canonicalize().unwrap_or(requested);
    worktree::project_identity_root(&resolved).unwrap_or(resolved)
}

fn project_audit(
    home: &Path,
    root: &str,
    action: audit::AuditAction,
    payload: serde_json::Value,
) -> Result<store::NewAuditEvent> {
    audit::event(
        audit::LOCAL_CLI_ACTOR,
        &claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
        Some(root),
        None,
        action,
        &payload,
    )
}

struct TaskSetup {
    json: Option<Value>,
    failed: bool,
}

fn skipped_task_setup(reason: &str, message: &str, json: bool) -> TaskSetup {
    let message = sanitize::sanitize_single_line(message);
    if !json {
        eprintln!("setup skipped: {message}");
    }
    TaskSetup {
        json: Some(serde_json::json!({
            "status": "skipped",
            "reason": reason,
            "error": message,
        })),
        failed: false,
    }
}

fn write_ship_audit(
    store: &store::BatonStore,
    home: &Path,
    action: baton::audit::AuditAction,
    target: &str,
    payload: serde_json::Value,
) -> Result<()> {
    let event = baton::audit::event(
        baton::audit::LOCAL_CLI_ACTOR,
        &baton::claim::installation_id(home).unwrap_or_else(|| "unclaimed".into()),
        Some(target),
        None,
        action,
        &payload,
    )?;
    store.append_audit_event(&event)?;
    Ok(())
}

/// Runs every trusted repository setup in its own checkout after a task
/// folder is created, in marker order. A failure or an unreadable trust
/// decision stops the sequence, mirroring the TUI overlay.
fn capped_permission_mode(
    policy: Option<&baton::policy::LoadedPolicy>,
    mode: PermissionMode,
) -> PermissionMode {
    policy.map(|policy| policy.cap(mode)).unwrap_or(mode)
}

fn ensure_remote_allowed(policy: Option<&baton::policy::LoadedPolicy>) -> Result<()> {
    if let Some(reason) = policy.and_then(|policy| policy.remote_denial()) {
        anyhow::bail!("{reason}");
    }
    Ok(())
}

/// Prints the keymap policy for `baton policy check` and `baton policy show`.
/// The base bindings follow the lock line so a support reader sees the exact
/// keys Baton resolves, not only whether a lock exists.
fn print_policy_keymap(policy: &baton::policy::LoadedPolicy) {
    let state = match policy.keymap_policy() {
        Some(keymap) if keymap.locked => "locked",
        Some(_) => "policy base",
        None => "user config",
    };
    println!("keymap | {state}");
    if let Some(bindings) = policy.keymap_bindings() {
        for (action, binding) in bindings {
            println!("keymap binding | {action}={binding}");
        }
    }
}

fn command_requires_remote(command: &cli::Commands) -> bool {
    matches!(
        command,
        cli::Commands::Serve { .. }
            | cli::Commands::Attach { .. }
            | cli::Commands::Grant { .. }
            | cli::Commands::Host {
                command: cli::HostCommand::Start { .. },
            }
            | cli::Commands::Mcp { http: Some(_), .. }
            | cli::Commands::Exec { ssh: Some(_), .. }
            | cli::Commands::Spawn { ssh: Some(_), .. }
            | cli::Commands::Chat { ssh: Some(_) }
            | cli::Commands::Worktrees { ssh: Some(_), .. }
    )
}

fn default_session_mode(home: &Path, policy: Option<&baton::policy::LoadedPolicy>) -> SessionMode {
    config::default_session_mode_with(home, policy)
}

fn run_task_folder_setups(
    home: &Path,
    record: &worktree::TaskFolderRecord,
    json: bool,
) -> Result<(Vec<serde_json::Value>, bool)> {
    let shell_bin = shell::default_shell();
    let store = match open_store(None) {
        Ok(store) => store,
        Err(error) => {
            let rows = record
                .repositories
                .iter()
                .map(|repository| {
                    serde_json::json!({
                        "repository": repository.source,
                        "checkout": repository.path,
                        "status": "skipped",
                        "reason": "store_unavailable",
                        "message": format!("{error:#}"),
                    })
                })
                .collect();
            if !json {
                println!("setup skipped: cannot open the store: {error:#}");
            }
            return Ok((rows, false));
        }
    };
    let targets: Vec<project_setup::RepositorySetup> = record
        .repositories
        .iter()
        .map(|repository| {
            let source = std::path::PathBuf::from(&repository.source);
            let source_root = worktree::project_identity_root(&source).unwrap_or(source);
            project_setup::RepositorySetup {
                label: std::path::Path::new(&repository.path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| repository.source.clone()),
                source_root,
                run_dir: std::path::PathBuf::from(&repository.path),
            }
        })
        .collect();
    let outcomes = project_setup::run_repositories(
        &shell_bin,
        &targets,
        |target, event| match event {
            project_setup::SetupProgress::Started { command, .. } => {
                if !json {
                    println!(
                        "[{}] $ {}",
                        target.label,
                        sanitize::sanitize_single_line(&command)
                    );
                }
            }
            project_setup::SetupProgress::Finished { result, .. } => {
                if !json {
                    if !result.output.is_empty() {
                        print!("{}", result.output);
                        if !result.output.ends_with('\n') {
                            println!();
                        }
                    }
                    println!(
                        "[{}] exit {}",
                        target.label,
                        result
                            .exit_code
                            .map(|code| code.to_string())
                            .unwrap_or_else(|| "signal".to_string())
                    );
                }
            }
        },
        |target| project_setup::trusted_setup(&store, &target.source_root),
        |target, report| {
            project_setup::write_audit(
                &store,
                home,
                crate::audit::LOCAL_CLI_ACTOR,
                &target.source_root,
                report,
                Some(&target.run_dir),
            )
        },
    );
    let mut rows = Vec::with_capacity(outcomes.len());
    let mut failed = false;
    for (target, outcome) in outcomes {
        let (status, sha256, reason) = match &outcome {
            project_setup::RepositoryOutcome::NoConfig => ("skipped", None, Some("no_config")),
            project_setup::RepositoryOutcome::Untrusted { sha256 } => {
                ("skipped", Some(sha256.clone()), Some("untrusted"))
            }
            project_setup::RepositoryOutcome::Unavailable { .. } => {
                ("failed", None, Some("trust_check_failed"))
            }
            project_setup::RepositoryOutcome::Trusted { sha256, report, .. } => {
                (report.status, Some(sha256.clone()), None)
            }
            project_setup::RepositoryOutcome::NotRun => ("skipped", None, Some("not_run")),
        };
        if status == "failed" || status == "cancelled" {
            failed = true;
        }
        let pending_setup_warning = match &outcome {
            project_setup::RepositoryOutcome::Trusted { report, .. } => {
                if report.status == "completed" {
                    project_setup::clear_pending(home, &target.run_dir)
                } else {
                    project_setup::mark_pending(home, &target.source_root, &target.run_dir)
                }
            }
            _ => None,
        };
        if let Some(warning) = &pending_setup_warning {
            eprintln!("warning: {warning}");
        }
        if !json {
            let short = sha256
                .as_deref()
                .map(|sha256| format!(" config {}", &sha256[..12.min(sha256.len())]))
                .unwrap_or_default();
            let why = reason
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            println!("setup {}: {}{short}{why}", target.label, status);
        }
        rows.push(serde_json::json!({
            "repository": target.source_root.to_string_lossy(),
            "checkout": target.run_dir.to_string_lossy(),
            "status": status,
            "config_sha256": sha256,
            "reason": reason,
            "pending_setup_warning": pending_setup_warning,
        }));
    }
    Ok((rows, failed))
}

fn run_task_setup(
    home: &Path,
    source_root: &Path,
    worktree_path: &Path,
    json: bool,
) -> Result<TaskSetup> {
    if project_config::read(source_root).is_err() {
        return Ok(TaskSetup {
            json: None,
            failed: false,
        });
    }
    let store = match open_store(None) {
        Ok(store) => store,
        Err(error) => {
            return Ok(skipped_task_setup(
                "store_unavailable",
                &format!("cannot open the store: {error:#}"),
                json,
            ))
        }
    };
    let decision = match project_setup::trusted_setup(&store, source_root) {
        Ok(decision) => decision,
        Err(error) => {
            return Ok(skipped_task_setup(
                "trust_check_failed",
                &format!("cannot check setup trust: {error:#}"),
                json,
            ))
        }
    };
    match decision {
        project_setup::SetupDecision::NoConfig => Ok(TaskSetup {
            json: None,
            failed: false,
        }),
        project_setup::SetupDecision::Untrusted { sha256 } => {
            let short = &sha256[..12.min(sha256.len())];
            if !json {
                println!("setup skipped: config {short} is not trusted");
            }
            Ok(TaskSetup {
                json: Some(serde_json::json!({
                    "status": "skipped",
                    "reason": "untrusted",
                    "config_sha256": sha256,
                })),
                failed: false,
            })
        }
        project_setup::SetupDecision::Trusted(setup) => {
            let short = &setup.sha256[..12.min(setup.sha256.len())];
            if !json {
                println!("setup: trusted config {short}");
            }
            let shell_bin = shell::default_shell();
            let report =
                project_setup::run(&shell_bin, worktree_path, &setup, |event| match event {
                    project_setup::SetupProgress::Started { command, .. } => {
                        if !json {
                            println!("$ {}", sanitize::sanitize_single_line(&command));
                        }
                    }
                    project_setup::SetupProgress::Finished { result, .. } => {
                        if !json {
                            if !result.output.is_empty() {
                                print!("{}", result.output);
                                if !result.output.ends_with('\n') {
                                    println!();
                                }
                            }
                            println!(
                                "exit {}",
                                result
                                    .exit_code
                                    .map(|code| code.to_string())
                                    .unwrap_or_else(|| "signal".to_string())
                            );
                        }
                    }
                });
            let warning = project_setup::write_audit(
                &store,
                home,
                audit::LOCAL_CLI_ACTOR,
                source_root,
                &report,
                Some(worktree_path),
            );
            if let Some(warning) = &warning {
                eprintln!("warning: cannot write the task setup audit row: {warning}");
            }
            let pending_warning = if report.status == "completed" {
                project_setup::clear_pending(home, worktree_path)
            } else {
                project_setup::mark_pending(home, source_root, worktree_path)
            };
            if let Some(warning) = &pending_warning {
                eprintln!("warning: {warning}");
            }
            if !json {
                println!("setup {}", report.status);
            }
            Ok(TaskSetup {
                json: Some(serde_json::json!({
                    "status": report.status,
                    "config_sha256": report.sha256,
                    "commands": report.commands.iter().map(|command| serde_json::json!({
                        "index": command.index,
                        "exit_code": command.exit_code,
                        "truncated": command.truncated,
                    })).collect::<Vec<_>>(),
                    "audit_warning": warning,
                    "pending_setup_warning": pending_warning,
                })),
                failed: report.status == "failed",
            })
        }
    }
}

fn run_project(command: cli::ProjectCommand, cwd: &Path, home: &Path) -> Result<()> {
    match command {
        cli::ProjectCommand::Clone { url, path, json } => {
            let destination = match path {
                Some(path) if path.is_absolute() => path,
                Some(path) => cwd.join(path),
                None => baton::projects::clone_destination(&url, cwd)?,
            };
            let cloned = baton::projects::clone_repo(
                &url,
                &destination,
                std::time::Duration::from_secs(300),
            )?;
            let root_text = cloned.to_string_lossy().to_string();
            let name = baton::projects::project_name(&root_text);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let store = open_store(None)?;
            let added = store.upsert_project(&root_text, &name, &now)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "url": sanitize::sanitize_single_line(&url),
                        "path": root_text,
                        "name": name,
                        "added": added,
                    }))?
                );
            } else {
                println!(
                    "cloned {} to {} | {} {}",
                    sanitize::sanitize_single_line(&url),
                    sanitize::sanitize_single_line(&root_text),
                    if added { "added" } else { "already added" },
                    sanitize::sanitize_single_line(&name)
                );
            }
        }
        cli::ProjectCommand::Add { path, json } => {
            let root = project_root_for_add(path, cwd)?;
            let root_text = root.to_string_lossy().to_string();
            let name = baton::projects::project_name(&root_text);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let store = open_store(None)?;
            let added = store.upsert_project(&root_text, &name, &now)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "added": added,
                        "path": root_text,
                        "name": name,
                    }))?
                );
            } else {
                println!(
                    "{} {} | {}",
                    if added { "added" } else { "already added" },
                    sanitize::sanitize_single_line(&name),
                    sanitize::sanitize_single_line(&root_text)
                );
            }
        }
        cli::ProjectCommand::Remove { path, json } => {
            let root = project_root_for_remove(path, cwd);
            let root_text = root.to_string_lossy().to_string();
            let name = baton::projects::project_name(&root_text);
            let store = open_store(None)?;
            let removed = store.remove_project(&root_text)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "removed": removed,
                        "path": root_text,
                        "name": name,
                    }))?
                );
            } else {
                println!(
                    "{} {} | {}",
                    if removed { "removed" } else { "not registered" },
                    sanitize::sanitize_single_line(&name),
                    sanitize::sanitize_single_line(&root_text)
                );
            }
        }
        cli::ProjectCommand::Trust { path, json } => {
            let root = project_root_for_add(path, cwd)?;
            let root_text = root.to_string_lossy().to_string();
            let name = baton::projects::project_name(&root_text);
            let Some(trust) = project_config::read_trust(&root)? else {
                anyhow::bail!(
                    "no {} at {}",
                    project_config::CONFIG_FILE,
                    project_config::config_path(&root).display()
                );
            };
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let store = open_store(None)?;
            let event = project_audit(
                home,
                &root_text,
                audit::AuditAction::ProjectTrust,
                serde_json::json!({ "config_sha256": trust.sha256 }),
            )?;
            store.set_project_trust(&root_text, Some(&trust.sha256), &now, &event)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "trusted": true,
                        "path": root_text,
                        "name": name,
                        "config_sha256": trust.sha256,
                        "setup": trust.setup,
                        "teardown": trust.teardown,
                        "turn_before": trust.turn_before,
                        "turn_after": trust.turn_after,
                    }))?
                );
            } else {
                println!(
                    "trusted {} | {} | config {}",
                    sanitize::sanitize_single_line(&name),
                    sanitize::sanitize_single_line(&root_text),
                    &trust.sha256[..12]
                );
                if !trust.setup.is_empty() {
                    println!("setup runs when a worktree is created:");
                    for command in &trust.setup {
                        println!("  $ {}", sanitize::sanitize_single_line(command));
                    }
                }
                if !trust.teardown.is_empty() {
                    println!("teardown runs when a worktree is cleaned:");
                    for command in &trust.teardown {
                        println!("  $ {}", sanitize::sanitize_single_line(command));
                    }
                }
                if !trust.turn_before.is_empty() {
                    println!("turn.before runs before each provider turn:");
                    for command in &trust.turn_before {
                        println!("  $ {}", sanitize::sanitize_single_line(command));
                    }
                }
                if !trust.turn_after.is_empty() {
                    println!("turn.after runs after each completed turn:");
                    for command in &trust.turn_after {
                        println!("  $ {}", sanitize::sanitize_single_line(command));
                    }
                }
            }
        }
        cli::ProjectCommand::Untrust { path, json } => {
            let root = project_root_for_remove(path, cwd);
            let root_text = root.to_string_lossy().to_string();
            let name = baton::projects::project_name(&root_text);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let store = open_store(None)?;
            let event = project_audit(
                home,
                &root_text,
                audit::AuditAction::ProjectUntrust,
                serde_json::json!({}),
            )?;
            let (removed, _) = store.set_project_trust(&root_text, None, &now, &event)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "removed": removed,
                        "path": root_text,
                        "name": name,
                    }))?
                );
            } else {
                println!(
                    "{} {} | {}",
                    if removed { "untrusted" } else { "not trusted" },
                    sanitize::sanitize_single_line(&name),
                    sanitize::sanitize_single_line(&root_text)
                );
            }
        }
        cli::ProjectCommand::Setup { path, yes, json } => {
            let root = project_root_for_add(path, cwd)?;
            let root_text = root.to_string_lossy().to_string();
            let name = baton::projects::project_name(&root_text);
            let setup = project_config::read(&root)?;
            let store = open_store(None)?;
            if store.project_trust_digest(&root_text)?.as_deref() != Some(setup.sha256.as_str()) {
                anyhow::bail!(
                    "project setup is not trusted for this config; run: baton project trust {}",
                    root.display()
                );
            }
            if json && !yes {
                anyhow::bail!("--json requires --yes for project setup");
            }
            if !yes {
                if !std::io::stdin().is_terminal() {
                    anyhow::bail!("project setup requires --yes when stdin is not a terminal");
                }
                println!(
                    "setup {} | {} commands | config {}",
                    sanitize::sanitize_single_line(&name),
                    setup.commands.len(),
                    &setup.sha256[..12]
                );
                for command in &setup.commands {
                    println!("  $ {}", sanitize::sanitize_single_line(command));
                }
                print!("[y]es to run, [c]ancel: ");
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    println!("cancelled");
                    return Ok(());
                }
            }

            let shell = shell::default_shell();
            let mut results = Vec::new();
            let mut audit_commands = Vec::new();
            let mut failed = false;
            for (index, command) in setup.commands.iter().enumerate() {
                if !json {
                    println!("$ {}", sanitize::sanitize_single_line(command));
                }
                let outcome = shell::run_with_shell(
                    &shell,
                    &root,
                    command,
                    std::time::Duration::from_secs(project_config::SETUP_TIMEOUT_SECS),
                );
                let (shown, exit_code, truncated, exit_label) = match outcome {
                    Ok(result) => {
                        if !json {
                            print!("{}", result.output);
                            if !result.output.is_empty() && !result.output.ends_with('\n') {
                                println!();
                            }
                            println!(
                                "exit {}",
                                result
                                    .exit_code
                                    .map(|code| code.to_string())
                                    .unwrap_or_else(|| "signal".to_string())
                            );
                        }
                        failed = result.exit_code != Some(0);
                        (
                            result.output,
                            result.exit_code,
                            result.truncated,
                            result
                                .exit_code
                                .map(|code| code.to_string())
                                .unwrap_or_else(|| "signal".to_string()),
                        )
                    }
                    Err(error) => {
                        let message = sanitize::sanitize_single_line(&format!("{error}"));
                        if !json {
                            println!("{message}");
                        }
                        failed = true;
                        (message, None, false, "error".to_string())
                    }
                };
                results.push(serde_json::json!({
                    "index": index,
                    "command": sanitize::sanitize_single_line(command),
                    "output": shown,
                    "exit_code": exit_code,
                    "exit": exit_label,
                    "truncated": truncated,
                }));
                audit_commands.push(serde_json::json!({
                    "index": index,
                    "exit_code": exit_code,
                    "truncated": truncated,
                }));
                if failed {
                    break;
                }
            }
            let status = if failed { "failed" } else { "completed" };
            let mut event = project_audit(
                home,
                &root_text,
                audit::AuditAction::ProjectSetup,
                serde_json::json!({
                    "config_sha256": setup.sha256,
                    "status": status,
                    "commands": audit_commands,
                }),
            )?;
            event.result = status.to_string();
            if let Err(error) = store.append_audit_event(&event) {
                eprintln!("warning: cannot write the setup audit row: {error}");
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": 1,
                        "status": status,
                        "path": root_text,
                        "name": name,
                        "config_sha256": setup.sha256,
                        "commands": results,
                    }))?
                );
            }
            if failed {
                anyhow::bail!("project setup failed");
            }
        }
    }
    Ok(())
}

fn run_grant(home: &Path, command: cli::GrantCommand) -> Result<()> {
    match command {
        cli::GrantCommand::List { json } => list_grants(json),
        cli::GrantCommand::Renew {
            grant_id,
            days,
            json,
        } => renew_grant(&grant_id, days, json),
        cli::GrantCommand::Revoke { grant_id, json } => revoke_grant(home, &grant_id, json),
    }
}

fn grant_json(grant: &store::GrantSummary) -> serde_json::Value {
    serde_json::json!({
        "grant_id": grant.grant_id,
        "state": grants::state(grant),
        "scopes": grant.scopes,
        "permission_ceiling": grant.permission_ceiling,
        "project_allowlist": grant.project_allowlist,
        "issued_at": grant.issued_at,
        "expires_at": grant.expires_at,
        "revoked_at": grant.revoked_at,
        "label": grant.label,
    })
}

fn list_grants(json: bool) -> Result<()> {
    let path = paths::baton_db_path();
    let grants = if path.exists() {
        let store = BatonStore::open_read_only(&path)?;
        grants::list(&store)?
    } else {
        Vec::new()
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": status::SCHEMA_VERSION,
                "grants": grants.iter().map(grant_json).collect::<Vec<_>>(),
            }))?
        );
        return Ok(());
    }
    if grants.is_empty() {
        println!("no grants yet");
        return Ok(());
    }
    println!(
        "{:<36} {:<8} {:<18} {:<24} {:<26} LABEL",
        "ID", "STATE", "CEILING", "SCOPES", "EXPIRES"
    );
    for grant in &grants {
        let label = grant
            .label
            .as_deref()
            .map(sanitize::sanitize_single_line)
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<36} {:<8} {:<18} {:<24} {:<26} {}",
            grant.grant_id,
            grants::state(grant),
            grant.permission_ceiling,
            grant.scopes.join(","),
            grant.expires_at,
            label
        );
    }
    Ok(())
}

fn renew_grant(grant_id: &str, days: i64, json: bool) -> Result<()> {
    let store = open_store(None)?;
    match grants::renew(&store, grant_id, days)? {
        grants::RenewOutcome::Missing => anyhow::bail!("no grant matches {grant_id}"),
        grants::RenewOutcome::Revoked => {
            anyhow::bail!("{grant_id} is revoked; pair the client again")
        }
        grants::RenewOutcome::Renewed(payload) => {
            let previous_expires_at = payload.previous_expires_at;
            let grant = payload.grant;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": status::SCHEMA_VERSION,
                        "grant_id": grant.grant_id,
                        "previous_expires_at": previous_expires_at,
                        "expires_at": grant.expires_at,
                    }))?
                );
            } else {
                let short = &grant.grant_id[..8.min(grant.grant_id.len())];
                println!(
                    "renewed {short} until {} (was {})",
                    grant.expires_at, previous_expires_at
                );
            }
        }
    }
    Ok(())
}

fn revoke_grant(home: &Path, grant_id: &str, json: bool) -> Result<()> {
    let store = open_store(None)?;
    if !grants::revoke(&store, home, grant_id)? {
        anyhow::bail!("no grant matches {grant_id}");
    }
    let short = &grant_id[..8.min(grant_id.len())];
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": status::SCHEMA_VERSION,
                "grant_id": grant_id,
                "revoked": true,
            }))?
        );
    } else {
        println!("revoked {short}");
    }
    Ok(())
}

fn run_host(home: &Path, command: cli::HostCommand) -> Result<()> {
    match command {
        cli::HostCommand::Takeover { pid } => takeover_host(home, pid),
        cli::HostCommand::Start { json } => {
            let status = host::start(home)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status.to_json())?);
            } else {
                println!("{}", status.line());
            }
            Ok(())
        }
        cli::HostCommand::Status { json } => {
            let status = host::status(home)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status.to_json())?);
            } else {
                println!("{}", status.line());
            }
            if !status.running {
                std::process::exit(1);
            }
            Ok(())
        }
        cli::HostCommand::Stop { json } => {
            let was_running = host::status(home)?.pid.is_some();
            let status = host::stop(home)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status.to_json())?);
            } else if was_running {
                println!("host stopped");
            } else {
                println!("host not running");
            }
            Ok(())
        }
    }
}

fn takeover_host(home: &Path, pid: u32) -> Result<()> {
    let path = paths::baton_db_path();
    if !path.exists() {
        anyhow::bail!(
            "no Baton store at {}; start baton serve first",
            path.display()
        );
    }
    let read_only = BatonStore::open_read_only(&path)?;
    let Some(claim) = read_only.get_host_claim()? else {
        anyhow::bail!("no host claim; start baton serve first");
    };
    if claim.pid != pid {
        anyhow::bail!(
            "the live claim belongs to pid {} started {}",
            claim.pid,
            claim.process_start
        );
    }
    if !process::process_identity_alive(claim.pid, Some(&claim.process_start)) {
        anyhow::bail!(
            "host pid {} is not live; start baton serve to replace the stale claim",
            claim.pid
        );
    }
    eprint!(
        "baton: take over the store from pid {} started {}? [y/N] ",
        claim.pid, claim.process_start
    );
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        anyhow::bail!("takeover cancelled");
    }

    let host_id = uuid::Uuid::new_v4().to_string();
    let store = BatonStore::open_hosted(&path, &host_id)?;
    let taken = match claim::takeover(&store, home, pid, &host_id, &claim::SystemProbe)? {
        claim::TakeoverOutcome::Taken(claim) => claim,
        claim::TakeoverOutcome::NoClaim => {
            anyhow::bail!("the host claim disappeared; no takeover was needed")
        }
        claim::TakeoverOutcome::Changed { pid, process_start } => {
            anyhow::bail!(
                "the host claim changed to pid {pid} started {process_start}; retry with that pid"
            )
        }
        claim::TakeoverOutcome::NotLive { pid } => {
            anyhow::bail!("host pid {pid} is no longer live; no takeover was needed")
        }
    };
    let children = process::terminate_host_children(&store, &claim.host_id);
    let settlement =
        store.settle_open_work_after_takeover(&format!("host pid {} was taken over", taken.pid));
    let released = store.release_host_claim(&host_id);
    let children = children?;
    let settlement = settlement?;
    if !released? {
        anyhow::bail!("takeover claim disappeared before release");
    }
    println!(
        "baton: took over from pid {} started {}",
        claim.pid, claim.process_start
    );
    println!(
        "baton: settled {} turn(s) and {} orchestration run(s)",
        settlement.turns, settlement.runs
    );
    println!(
        "baton: stopped {} provider child(ren) from the old host",
        children.reaped.len()
    );
    for error in &children.errors {
        eprintln!("baton: child shutdown: {error}");
    }
    println!("baton: the old host is fenced out; start baton serve for a new host");
    Ok(())
}

fn reconcile_startup_orchestrations() {
    let Ok(store) = open_store(None) else {
        return;
    };
    match orchestrate::reconcile_abandoned_runs(&store) {
        Ok(runs) => {
            for run in runs {
                eprintln!(
                    "recovered abandoned orchestration {} ({}, {} completed, {} failed, {} skipped, {} cancelled, {} needs input)",
                    &run.run_id[..8.min(run.run_id.len())],
                    run.status,
                    run.completed_tasks,
                    run.failed_tasks,
                    run.skipped_tasks,
                    run.cancelled_tasks,
                    run.needs_input_tasks
                );
            }
        }
        Err(error) => {
            if std::env::var_os("BATON_DEBUG_PROCESS").is_some() {
                eprintln!("baton orchestration recovery failed: {error}");
            }
        }
    }
}

fn reap_startup_processes() {
    let Ok(store) = open_store(None) else {
        return;
    };
    let Ok(report) = process::reap_orphans(&store) else {
        return;
    };
    if let Some(summary) = report.summary() {
        eprintln!("{summary}");
    }
    if std::env::var_os("BATON_DEBUG_PROCESS").is_some() {
        eprintln!(
            "baton process check: reaped={} gone={} live_owners={} mismatches={} unverifiable={} errors={}",
            report.reaped.len(),
            report.already_gone,
            report.live_owners,
            report.identity_mismatches.len(),
            report.unverifiable,
            report.errors.len()
        );
        for (row, actual) in &report.identity_mismatches {
            eprintln!(
                "baton process mismatch: pid={} provider={} expected={:?} actual={:?}",
                row.pid, row.provider, row.command, actual
            );
        }
    }
}

fn run_serve(
    home: &Path,
    stdio: bool,
    socket: Option<&str>,
    policy: Option<&baton::policy::LoadedPolicy>,
) -> Result<()> {
    let host_id = uuid::Uuid::new_v4().to_string();
    let store = BatonStore::open_hosted(&paths::baton_db_path(), &host_id)?;
    let claimed = match claim::acquire(&store, home, &host_id, &claim::SystemProbe)? {
        claim::ClaimOutcome::Claimed(claim) => claim,
        claim::ClaimOutcome::Refused(refusal) => {
            eprintln!("baton: {refusal}");
            std::process::exit(refusal.exit_code());
        }
    };
    let reaped = process::reap_orphans(&store)?;
    if let Some(summary) = reaped.summary() {
        eprintln!("baton: {summary}");
    }
    for error in &reaped.errors {
        eprintln!("baton: reaper: {error}");
    }
    let turns = store.reconcile_running_turns(None)?;
    let runs = orchestrate::reconcile_abandoned_runs(&store)?;
    // No turn can still be running after this host starts, so any live reply
    // left by a crashed host is stale.
    store.clear_live_replies()?;
    baton::usage_pricing::spawn_refresh(home);
    let socket_target = if stdio {
        None
    } else {
        Some(
            socket
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| serve::socket_path(home)),
        )
    };
    let listener = match socket_target.as_deref() {
        Some(path) => match serve::bind_socket(path) {
            Ok(listener) => Some(listener),
            Err(error) => {
                let loop_result = Err(anyhow::anyhow!("bind {}: {error}", path.display()));
                return serve::finish_host(&store, &host_id, loop_result);
            }
        },
        None => None,
    };
    #[cfg(windows)]
    let socket_target = listener.clone();
    eprintln!(
        "baton: host ready pid {} host {} installation {}{}",
        claimed.pid,
        claimed.host_id,
        claimed.installation_id,
        socket_target
            .as_ref()
            .map(|path| format!(" socket {}", path.display()))
            .unwrap_or_default()
    );
    if !turns.is_empty() {
        eprintln!("baton: settled {} unfinished turn(s)", turns.len());
    }
    if !runs.is_empty() {
        eprintln!(
            "baton: settled {} abandoned orchestration run(s)",
            runs.len()
        );
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match (listener, socket_target.as_deref()) {
        (Some(listener), Some(path)) => {
            let shared = Arc::new(Mutex::new(store));
            let root = std::env::current_dir()?;
            let mut engine = Some(serve::ServeEngine::start(shared.clone(), home, &root)?);
            let pool = engine.as_ref().map(serve::ServeEngine::pool);
            let (scheduler_stop, scheduler_shutdown) = tokio::sync::watch::channel(false);
            let scheduler = pool.as_ref().map(|pool| {
                runtime.spawn(serve::schedule_loop(
                    shared.clone(),
                    home.to_path_buf(),
                    pool.clone(),
                    policy.cloned(),
                    scheduler_shutdown.clone(),
                ))
            });
            let retention = runtime.spawn(serve::retention_loop(
                shared.clone(),
                home.to_path_buf(),
                policy.cloned(),
                scheduler_shutdown,
            ));
            let result = runtime.block_on(serve::socket_loop(
                listener,
                shared.clone(),
                home,
                path,
                pool,
            ));
            // A tick runs on a blocking thread that abort cannot cancel, so
            // new ticks stop and the active tick joins before engines stop.
            let _ = scheduler_stop.send(true);
            if let Some(scheduler) = scheduler {
                if let Err(error) = runtime.block_on(scheduler) {
                    eprintln!("baton: scheduler shutdown: {error}");
                }
            }
            if let Err(error) = runtime.block_on(retention) {
                eprintln!("baton: retention shutdown: {error}");
            }
            if let Some(engine) = engine.as_mut() {
                engine.stop();
            }
            let store = shared.lock().unwrap();
            let finished = serve::finish_host(&store, &host_id, result);
            drop(store);
            finished?;
        }
        _ => {
            let loop_result = runtime.block_on(serve::stdio_loop(&store));
            serve::finish_host(&store, &host_id, loop_result)?;
        }
    }
    eprintln!("baton: host stopped");
    Ok(())
}

fn search_snippet(text: &str, query: &str) -> String {
    let query = query.to_lowercase();
    let line = text
        .lines()
        .find(|line| line.to_lowercase().contains(&query))
        .or_else(|| text.lines().next())
        .unwrap_or("");
    let mut snippet: String = line.trim().chars().take(160).collect();
    if line.trim().chars().count() > 160 {
        snippet.push('…');
    }
    snippet
}

fn default_provider_from_configs(home: &Path, cwd: &Path) -> ProviderId {
    let configured = config::get_default_provider(home);
    let resolved = resolve_config(home, cwd);
    let installed = ProviderId::all()
        .iter()
        .copied()
        .filter(|provider| doctor::find_executable(provider.binary_name()).is_some())
        .collect::<Vec<_>>();
    let api = ProviderId::all()
        .iter()
        .copied()
        .filter(|provider| resolved.for_provider(*provider).mode == crate::config::AuthMode::Api)
        .collect::<Vec<_>>();
    config::pick_default_provider(configured, &installed, &api)
}

fn resolve_thread(store: &BatonStore, thread_id: &str) -> Result<store::ThreadRow> {
    let exact = store.get_thread(thread_id)?;
    if let Some(thread) = exact {
        return Ok(thread);
    }
    store
        .list_threads(None)?
        .into_iter()
        .find(|thread| thread.id.starts_with(thread_id))
        .ok_or_else(|| anyhow::anyhow!("no thread matches {thread_id}"))
}

fn run_chat(
    cli: cli::Cli,
    home: &Path,
    cwd: &Path,
    permission_override: Option<PermissionMode>,
    policy: Option<baton::policy::LoadedPolicy>,
    initial_prompt: Option<String>,
    requested_effort: Option<String>,
) -> Result<()> {
    claim::ensure_installation_id(home)?;
    let (store, client_refusal) = claim::open_tui_store(&paths::baton_db_path())?;
    let client_refusal = client_refusal.map(|refusal| refusal.to_string());
    let store = Arc::new(Mutex::new(store));
    let resolved = resolve_config(home, cwd);
    let cursor_home = cli
        .cursor_home
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(paths::cursor_global_home);
    let grok_home = cli
        .grok_home
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(paths::grok_global_home);
    let requested_mode = match cli.mode.as_deref() {
        Some(value) => Some(SessionMode::parse(value).ok_or_else(|| {
            anyhow::anyhow!("unknown mode \"{value}\"; use single or orchestrate")
        })?),
        None => None,
    };

    // A configured agent name must reach its adapter. Parsing only built-in
    // providers here used to fall back to Codex and run the wrong harness.
    let (requested_provider, requested_agent) = match cli.provider.as_deref() {
        Some(value) => {
            let key = crate::types::ProviderKey::parse(value)
                .ok_or_else(|| anyhow::anyhow!("unknown provider {value}"))?;
            match key.builtin() {
                Some(provider) => (Some(provider), None),
                None => {
                    let configured = crate::config::configured_agents(home)
                        .unwrap_or_default()
                        .contains_key(&key);
                    if configured {
                        (None, Some(key))
                    } else {
                        anyhow::bail!("unknown provider {key}");
                    }
                }
            }
        }
        None => (None, None),
    };
    if cli.thread.is_some() {
        if let Some(agent) = requested_agent.as_ref() {
            anyhow::bail!(
                "agent {agent} cannot switch an existing thread yet; start a new thread with -p {agent}"
            );
        }
    }
    let mut thread = match &cli.thread {
        Some(thread_id) => {
            let guard = store.lock().unwrap();
            resolve_thread(&guard, thread_id)?
        }
        None => {
            let provider =
                requested_provider.unwrap_or_else(|| default_provider_from_configs(home, cwd));
            let agent_model = requested_agent.as_ref().and_then(|key| {
                crate::config::configured_agents(home)
                    .ok()
                    .and_then(|agents| agents.get(key).and_then(|agent| agent.model.clone()))
            });
            let model = cli.model.clone().or(agent_model);
            let mut thread = guard_draft_thread(&store, provider, model, cwd)?;
            if let Some(agent) = requested_agent.as_ref() {
                thread.provider_key = agent.clone();
            }
            thread.session_mode = default_session_mode(home, policy.as_ref());
            thread.permission_mode = resolved.for_provider(provider).permission_mode;
            thread
        }
    };
    // An explicit -p names the harness the user wants; resuming an
    // interrupted thread for this cwd must not silently override it.
    if cli.thread.is_none() && cli.provider.is_none() {
        if let Ok(Some(interrupted)) = store
            .lock()
            .unwrap()
            .interrupted_thread_for_cwd(&cwd.to_string_lossy())
        {
            thread = interrupted;
        }
    }
    if let Some(mode) = permission_override {
        thread.permission_mode = mode;
    }
    if let Some(effort) = requested_effort.as_deref() {
        if !thread.provider_key.supports_effort() {
            anyhow::bail!(
                "{} does not support --effort; use a harness that advertises one",
                thread.provider_key
            );
        }
        thread.reasoning_effort = Some(effort.to_string());
        let guard = store.lock().unwrap();
        if client_refusal.is_none() && guard.get_thread(&thread.id)?.is_some() {
            guard.set_thread_effort(&thread.id, Some(effort))?;
        }
    } else if cli.effort.is_some() {
        thread.reasoning_effort = None;
        let guard = store.lock().unwrap();
        if client_refusal.is_none() && guard.get_thread(&thread.id)?.is_some() {
            guard.set_thread_effort(&thread.id, None)?;
        }
    }
    if let Some(mode) = requested_mode {
        thread.session_mode = mode;
        let guard = store.lock().unwrap();
        if client_refusal.is_none() && guard.get_thread(&thread.id)?.is_some() {
            guard.set_thread_session_mode(&thread.id, mode)?;
        }
    }

    let tokio_runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let adapters = baton::runtime::build_adapters(&store, home, cwd);
    let (interrupt_handles, steer_handles, adapter_lifecycles) = tokio_runtime.block_on(async {
        let mut handles = Vec::new();
        let mut steer_handles = Vec::new();
        let mut lifecycles = HashMap::new();
        for adapter in &adapters {
            let adapter = adapter.lock().await;
            handles.push((adapter.id(), adapter.interrupt_handle()));
            if let Some(handle) = adapter.steer_handle() {
                steer_handles.push((adapter.id(), handle));
            }
            if let Some(lifecycle) = adapter.lifecycle() {
                lifecycles.insert(adapter.id(), lifecycle);
            }
        }
        (handles, steer_handles, lifecycles)
    });

    let (engine_command_sender, engine_command_receiver) = tokio::sync::mpsc::unbounded_channel();
    let (engine_event_sender, engine_event_receiver) = std::sync::mpsc::channel();
    let (turn_event_sender, turn_event_receiver) = std::sync::mpsc::channel();

    baton::usage_pricing::spawn_refresh(home);
    let runtime_home = home.to_path_buf();
    let engine_store = store.clone();
    let engine_task = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let _ = rt.block_on(run_engine(
            engine_store,
            EngineInput {
                home: runtime_home,
                adapters,
                interrupt_handles,
                steer_handles,
                command_receiver: engine_command_receiver,
                engine_event_sender,
                turn_event_sender,
            },
        ));
    });

    let shutdown_owner = client_refusal.is_none().then(|| store.clone());
    let result = tui::run_tui(
        store,
        tui::TuiLaunch {
            home: home.to_path_buf(),
            cursor_home,
            grok_home,
            thread,
            adapter_lifecycles,
            engine_command_sender,
            engine_event_receiver,
            turn_event_receiver,
            initial_prompt,
            permission_override,
            policy,
            client_refusal,
        },
    );

    let _ = engine_task.join();
    if let Some(store) = shutdown_owner {
        let guard = store.lock().unwrap();
        let report = process::terminate_own_children(&guard);
        if std::env::var_os("BATON_DEBUG_PROCESS").is_some() {
            eprintln!("baton shutdown process sweep: {report:?}");
        }
    }
    result
}

fn guard_draft_thread(
    store: &Arc<Mutex<BatonStore>>,
    provider: ProviderId,
    model: Option<String>,
    cwd: &Path,
) -> Result<store::ThreadRow> {
    let guard = store.lock().unwrap();
    Ok(guard.draft_thread(NewThread {
        title: "New thread".to_string(),
        cwd: cwd.to_string_lossy().to_string(),
        provider_key: None,
        current_provider: provider,
        current_model: model,
    }))
}

/// Reads `--answers` from a literal or an `@file`, which may be UTF-16 text
/// saved by Windows PowerShell.
fn parse_answers(answers: Option<String>) -> Result<Value> {
    let raw = answers.ok_or_else(|| anyhow::anyhow!("--answer needs --answers"))?;
    let raw = match raw.strip_prefix('@') {
        Some(path) => baton::text_input::read(std::path::Path::new(path))
            .with_context(|| format!("read answers from {path}"))?,
        None => raw,
    };
    let answers: Value = serde_json::from_str(&raw).context("--answers is not a JSON object")?;
    if !answers.is_object() {
        anyhow::bail!("--answers must be a JSON object mapped by prompt id");
    }
    Ok(answers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_progress_marker_names_declined_apart_from_failed() {
        assert_eq!(tool_progress_marker(Some(0), false), "✓");
        assert_eq!(tool_progress_marker(Some(2), false), "✗");
        assert_eq!(tool_progress_marker(None, false), "✓");
        assert_eq!(tool_progress_marker(Some(-1), true), "⊘");
        assert_eq!(tool_progress_marker(None, true), "⊘");
    }

    #[test]
    fn answers_accept_a_utf16_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("answers.json");
        let mut bytes = vec![0xff, 0xfe];
        for unit in "{\"features\":[\"CI\"]}".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();

        let answers = parse_answers(Some(format!("@{}", path.display()))).unwrap();

        assert_eq!(answers["features"][0], "CI");
    }

    #[test]
    fn remote_commands_are_identified_for_the_policy_gate() {
        let parse = |args: &[&str]| {
            let cli = cli::Cli::try_parse_from(args).unwrap();
            command_requires_remote(cli.command.as_ref().unwrap())
        };
        assert!(parse(&["baton", "serve"]));
        assert!(parse(&[
            "baton",
            "attach",
            "--url",
            "baton://local#grant=x"
        ]));
        assert!(parse(&["baton", "grant", "list"]));
        assert!(parse(&["baton", "host", "start"]));
        assert!(parse(&[
            "baton",
            "mcp",
            "--http",
            "127.0.0.1:0",
            "--token-file",
            "/tmp/token"
        ]));
        assert!(parse(&["baton", "exec", "--ssh", "nowhere", "hi"]));
        assert!(parse(&["baton", "spawn", "--ssh", "nowhere", "hi"]));
        assert!(parse(&["baton", "chat", "--ssh", "nowhere"]));
        assert!(parse(&["baton", "worktrees", "--ssh", "nowhere", "--json"]));
        assert!(!parse(&["baton", "host", "status"]));
        assert!(!parse(&["baton", "status"]));
        assert!(!parse(&["baton", "policy", "show"]));
    }

    #[test]
    fn a_locked_default_mode_overrides_the_user_config() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultMode":"orchestrate"}"#,
        )
        .unwrap();
        let policy_path = home.path().join("policy.json");
        std::fs::write(
            &policy_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":true}},"limits":{}}"#,
        )
        .unwrap();
        let policy = baton::policy::load_from(&policy_path).unwrap();
        assert_eq!(
            default_session_mode(home.path(), Some(&policy)),
            SessionMode::Single
        );
        assert_eq!(
            default_session_mode(home.path(), None),
            SessionMode::Orchestrate
        );
    }

    #[test]
    fn an_unlocked_default_mode_yields_to_the_user_config() {
        let home = tempfile::tempdir().unwrap();
        let policy_path = home.path().join("policy.json");
        std::fs::write(
            &policy_path,
            r#"{"schemaVersion":1,"organization":"Example Corp","settings":{"defaultMode":{"value":"single","locked":false}},"limits":{}}"#,
        )
        .unwrap();
        let policy = baton::policy::load_from(&policy_path).unwrap();
        assert_eq!(
            default_session_mode(home.path(), Some(&policy)),
            SessionMode::Single
        );
        std::fs::write(
            home.path().join("config.json"),
            r#"{"defaultMode":"orchestrate"}"#,
        )
        .unwrap();
        assert_eq!(
            default_session_mode(home.path(), Some(&policy)),
            SessionMode::Orchestrate
        );
    }

    #[test]
    fn update_plan_routes_managed_installs_and_refuses_unknown_paths() {
        let home = Path::new("/Users/test");
        assert_eq!(
            update_plan(
                Path::new("/opt/homebrew/Cellar/baton/0.4.23/bin/baton"),
                home
            ),
            UpdatePlan::Brew
        );
        assert_eq!(
            update_plan(Path::new("/opt/homebrew/bin/baton"), home),
            UpdatePlan::Brew
        );
        assert_eq!(
            update_plan(Path::new("/Users/test/.local/bin/baton"), home),
            UpdatePlan::Cargo {
                root: PathBuf::from("/Users/test/.local"),
            }
        );
        assert_eq!(
            update_plan(Path::new("/Users/test/.cargo/bin/baton"), home),
            UpdatePlan::Cargo {
                root: PathBuf::from("/Users/test/.cargo"),
            }
        );
        assert_eq!(
            update_plan(Path::new("/Users/test/bin/baton"), home),
            UpdatePlan::Cargo {
                root: PathBuf::from("/Users/test"),
            }
        );
        assert_eq!(
            update_plan(
                Path::new("/Users/test/AppData/Local/Baton/bin/baton.exe"),
                home
            ),
            UpdatePlan::Cargo {
                root: PathBuf::from("/Users/test/AppData/Local/Baton"),
            }
        );
        assert!(matches!(
            update_plan(Path::new("/tmp/homebrew/baton"), home),
            UpdatePlan::Manual(_)
        ));
        assert!(matches!(
            update_plan(Path::new("/tmp/baton"), home),
            UpdatePlan::Manual(_)
        ));
    }
}
