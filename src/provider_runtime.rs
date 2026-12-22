//! Provider process wiring shared by the CLI, MCP, and the TUI engine.

use anyhow::Result;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adapters::claude::ClaudeAdapter;
use crate::adapters::opencode::{OpenCodeAdapter, OpenCodeChild, OpenCodeSpawner};
use crate::adapters::CompactSessionInput;
use crate::adapters::{
    BatonAdapter, CodexAdapter, ForkSessionInput, RevertSessionInput, TransportHalves,
};
use crate::config::provider_auth_env;
use crate::process::{self, ProcessRecorder};
use crate::runtime::{SharedAdapter, SharedStore};
use crate::store::{BatonStore, ThreadRow};
use crate::types::{NativeSessionRef, ProviderId};

pub fn spawn_tracked_provider(
    mut command: tokio::process::Command,
    provider: ProviderId,
    recorder: &ProcessRecorder,
) -> Result<TransportHalves> {
    command.kill_on_drop(true);
    crate::windows_path::bound_windows_child_path_tokio(&mut command);
    let child = command.spawn()?;
    let pid = child
        .id()
        .ok_or_else(|| anyhow::anyhow!("{provider} did not expose a process id"))?;
    // Start the guard before the durable record, so every recorded child has
    // a watchdog even if this process dies immediately after the write.
    let _ = process::spawn_parent_watchdog(pid);
    recorder.record(pid, provider, None, "")?;
    let recorder = recorder.clone();
    crate::adapters::child_halves_with_cleanup(child, Some(Box::new(move || recorder.forget(pid))))
}

pub fn build_codex_adapter(store: &SharedStore, cwd: &std::path::Path) -> SharedAdapter {
    let recorder = ProcessRecorder::new(store.clone(), cwd.to_string_lossy().to_string());
    build_codex_adapter_with_recorder(cwd, recorder)
}

pub fn build_codex_adapter_with_recorder(
    cwd: &std::path::Path,
    recorder: ProcessRecorder,
) -> SharedAdapter {
    // Every Codex spawn path (engine, fork, resume, compact) builds here, so a
    // configured wrapper cannot be bypassed.
    let (program, leading) = crate::config::configured_command_override(ProviderId::Codex)
        .unwrap_or_else(|| ("codex".to_string(), Vec::new()));
    let cwd_for_codex = cwd.to_path_buf();
    let spawn_program = program.clone();
    let spawn_leading = leading.clone();
    let spawner = Arc::new(
        move |auth_env: &[(String, String)]| -> Result<TransportHalves> {
            let mut command = tokio::process::Command::new(&spawn_program);
            command.args(&spawn_leading);
            command.args(["app-server"]);
            command.current_dir(&cwd_for_codex);
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::null());
            for (key, value) in auth_env {
                command.env(key, value);
            }
            spawn_tracked_provider(command, ProviderId::Codex, &recorder)
        },
    );
    let identity_program = program;
    Arc::new(tokio::sync::Mutex::new(
        Box::new(CodexAdapter::with_identity(
            spawner,
            Arc::new(move || codex_cli_identity(&identity_program)),
        )) as Box<dyn BatonAdapter>,
    ))
}

/// The identity of the configured `codex` program. A package upgrade replaces
/// the file, so the adapter can retire a runtime spawned from the old one.
fn codex_cli_identity(program: &str) -> Option<String> {
    let path = crate::doctor::find_executable(program)?;
    cli_identity_for(&path)
}

fn cli_identity_for(path: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let metadata = std::fs::metadata(&canonical).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!(
            "{}:{}:{}:{}:{}",
            canonical.display(),
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            modified
        ))
    }
    #[cfg(not(unix))]
    {
        Some(format!(
            "{}:{}:{}",
            canonical.display(),
            metadata.len(),
            modified
        ))
    }
}

pub fn build_claude_adapter_with_recorder(
    _cwd: &std::path::Path,
    recorder: ProcessRecorder,
) -> SharedAdapter {
    let spawner: crate::adapters::claude::ClaudeSpawner = Arc::new(
        move |input: &crate::adapters::TurnStartInput,
              session: Option<&NativeSessionRef>|
              -> Result<TransportHalves> {
            let mut command = tokio::process::Command::new("claude");
            command.args(ClaudeAdapter::command_args(input, session));
            command.current_dir(&input.cwd);
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::null());
            for (key, value) in &input.auth_env {
                command.env(key, value);
            }
            spawn_tracked_provider(command, ProviderId::Claude, &recorder)
        },
    );
    Arc::new(tokio::sync::Mutex::new(
        Box::new(ClaudeAdapter::new(spawner)) as Box<dyn BatonAdapter>,
    ))
}

pub fn build_opencode_adapter(store: &SharedStore, cwd: &std::path::Path) -> SharedAdapter {
    let recorder = ProcessRecorder::new(store.clone(), cwd.to_string_lossy().to_string());
    build_opencode_adapter_with_recorder(cwd, recorder)
}

/// The OpenCode server command. The resolved auth environment is passed to
/// the child so a Baton-saved key reaches the same process the turn uses.
fn opencode_command(
    port: u16,
    password: &str,
    auth_env: &[(String, String)],
    command_override: Option<&(String, Vec<String>)>,
) -> tokio::process::Command {
    let (program, leading) = match command_override {
        Some((program, leading)) => (program.as_str(), leading.as_slice()),
        None => ("opencode", &[][..]),
    };
    let mut command = tokio::process::Command::new(program);
    command.args(leading);
    command.args(["serve", "--hostname=127.0.0.1", "--port", &port.to_string()]);
    command.env("OPENCODE_PASSWORD", password);
    command.env("OPENCODE_SERVER_PASSWORD", password);
    command.env("OPENCODE_CONFIG_CONTENT", "{}");
    for (key, value) in auth_env {
        command.env(key, value);
    }
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::null());
    // The server never sees stdin EOF (it is null), so it must die with baton.
    command.kill_on_drop(true);
    command
}

pub fn build_opencode_adapter_with_recorder(
    _cwd: &std::path::Path,
    recorder: ProcessRecorder,
) -> SharedAdapter {
    let recorder_for_spawner = recorder.clone();
    let command_override = crate::config::configured_command_override(ProviderId::OpenCode);
    let spawn_override = command_override.clone();
    let program_label = command_override
        .as_ref()
        .map(|(program, _)| program.clone())
        .unwrap_or_else(|| "opencode".to_string());
    let usage_argv = command_override
        .map(|(program, leading)| {
            std::iter::once(std::ffi::OsString::from(program))
                .chain(leading.into_iter().map(std::ffi::OsString::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec![std::ffi::OsString::from("opencode")]);
    let spawner: OpenCodeSpawner = Arc::new(
        move |auth_env: &[(String, String)]| -> Result<OpenCodeChild> {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let port = listener.local_addr()?.port();
            drop(listener);
            let password = format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            );
            let mut command = opencode_command(port, &password, auth_env, spawn_override.as_ref());
            crate::windows_path::bound_windows_child_path_tokio(&mut command);
            let mut child = command.spawn()?;
            let pid = child
                .id()
                .ok_or_else(|| anyhow::anyhow!("opencode did not expose a process id"))?;
            let fallback = format!("{program_label} serve --hostname=127.0.0.1 --port {port}");
            // Start the guard before the durable record, so every recorded
            // child has a watchdog even if this process dies after the write.
            let _ = process::spawn_parent_watchdog(pid);
            if let Err(error) =
                recorder_for_spawner.record(pid, ProviderId::OpenCode, Some(port), &fallback)
            {
                let _ = child.start_kill();
                return Err(error);
            }
            Ok(OpenCodeChild {
                port,
                password,
                child,
            })
        },
    );
    Arc::new(tokio::sync::Mutex::new(
        Box::new(OpenCodeAdapter::with_usage(
            spawner,
            recorder,
            crate::opencode_usage::OpenCodeUsageProbe::new_with_argv(usage_argv),
        )) as Box<dyn BatonAdapter>,
    ))
}

/// Fork a provider-native session when the provider supports it. Returns the
/// provider, new native session id, and model used for the fork.
/// The provider config for a native operation: the thread pin when present,
/// otherwise the session's profile, otherwise the global active profile.
fn pinned_provider_config(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    provider: ProviderId,
) -> Result<crate::config::EffectiveProviderConfig> {
    let pin = match store.get_thread_profile(&source.id, provider)? {
        Some(profile) => Some(profile),
        None => store
            .get_provider_session(&source.id, provider)?
            .and_then(|session| session.profile),
    };
    Ok(crate::config::resolve_provider_config_pinned(
        provider,
        home,
        Path::new(&source.cwd),
        None,
        None,
        None,
        pin.as_deref(),
    ))
}

/// A native session belongs to the account that opened it. A fork, rewind, or
/// resume under a different profile must not reuse that session id.
pub fn ensure_session_profile(
    provider: ProviderId,
    session: &crate::store::ProviderSessionRow,
    current_profile: Option<&str>,
) -> Result<()> {
    if session.profile.as_deref() != current_profile {
        anyhow::bail!(
            "the {provider} session was opened with profile {}, but the active profile is {}; switch the profile or start a new session",
            session.profile.as_deref().unwrap_or("default"),
            current_profile.unwrap_or("default")
        );
    }
    Ok(())
}

/// What a native fork should copy. A default fork carries the cutoff resolved
/// before the provider call so the call can recheck the source and the commit
/// can bind the provider copy to the same history.
#[derive(Debug, Clone, Copy)]
pub enum NativeForkScope<'a> {
    Latest { cutoff: i64, identity: &'a str },
    Through(i64),
    Whole,
}

pub async fn fork_native_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    scope: NativeForkScope<'_>,
    recorder: ProcessRecorder,
) -> Result<Option<(ProviderId, String, String)>> {
    if let Some(session) = store.get_provider_session(&source.id, source.current_provider)? {
        let current = pinned_provider_config(store, home, source, source.current_provider)?;
        ensure_session_profile(
            source.current_provider,
            &session,
            current.profile.as_deref(),
        )?;
    }
    match source.current_provider {
        ProviderId::Codex => Ok(fork_codex_session(store, home, source, scope, recorder)
            .await?
            .map(|(id, model)| (ProviderId::Codex, id, model))),
        ProviderId::OpenCode => {
            if matches!(scope, NativeForkScope::Through(_)) {
                anyhow::bail!("opencode native fork supports whole sessions only; omit --turn");
            }
            Ok(fork_opencode_session(store, home, source, recorder)
                .await?
                .map(|(id, model)| (ProviderId::OpenCode, id, model)))
        }
        _ => anyhow::bail!(
            "{} has no native fork; omit --native to fork this transcript",
            source.provider_key
        ),
    }
}

async fn fork_opencode_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    recorder: ProcessRecorder,
) -> Result<Option<(String, String)>> {
    let session = store
        .get_provider_session(&source.id, ProviderId::OpenCode)?
        .ok_or_else(|| anyhow::anyhow!("source thread has no opencode session"))?;
    let cutoff = store.latest_fork_turn(&source.id)?;
    store.ensure_fork_turn_provider(&source.id, cutoff, ProviderId::OpenCode)?;
    let provider_config = pinned_provider_config(store, home, source, ProviderId::OpenCode)?;
    let model = source
        .current_model
        .clone()
        .unwrap_or_else(|| provider_config.model.clone());
    let adapter = build_opencode_adapter_with_recorder(&PathBuf::from(&source.cwd), recorder);
    let mut adapter = adapter.lock().await;
    let native = adapter
        .fork_session(ForkSessionInput {
            cwd: source.cwd.clone(),
            model: model.clone(),
            session: NativeSessionRef {
                native_session_id: session.native_session_id,
                rollout_path: session.rollout_path,
            },
            auth_env: provider_auth_env(&provider_config),
            last_turn_id: None,
        })
        .await;
    let _ = adapter.dispose().await;
    let native = native?;
    Ok(native.map(|id| (id, model)))
}

#[derive(Debug, Clone, Copy)]
pub struct NativeRewindOutcome {
    pub provider_retry_skipped: bool,
}

/// Completes a Codex native rewind with a durable recovery marker. If a
/// pending marker already exists for this turn, the provider call is skipped
/// and only Baton's store rewind is retried.
pub async fn rewind_to_turn(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    turn: i64,
    recorder: ProcessRecorder,
) -> Result<NativeRewindOutcome> {
    if !matches!(
        source.current_provider,
        ProviderId::Codex | ProviderId::OpenCode
    ) {
        anyhow::bail!(
            "{} has no native rewind; it is implemented for codex and opencode",
            source.provider_key
        );
    }
    if let Some(pending) = store.native_rewind_pending(&source.id)? {
        if pending.turn != turn {
            anyhow::bail!(
                "thread has a pending {} native rewind to turn {}; run `baton rewind -t {} --turn {}` without --native to finish it first",
                pending.provider,
                pending.turn,
                &source.id[..8.min(source.id.len())],
                pending.turn
            );
        }
        store.rewind_thread_keeping_provider_sessions(&source.id, turn)?;
        return Ok(NativeRewindOutcome {
            provider_retry_skipped: true,
        });
    }
    let provider = source.current_provider;
    if let Some(session) = store.get_provider_session(&source.id, provider)? {
        let current = pinned_provider_config(store, home, source, provider)?;
        ensure_session_profile(provider, &session, current.profile.as_deref())?;
    }
    let reverted = revert_native_session(store, home, source, turn, recorder).await?;
    if !reverted {
        anyhow::bail!("{provider} did not confirm native rewind");
    }
    if let Err(error) = store.set_native_rewind_pending(&source.id, provider, turn) {
        anyhow::bail!(
            "{provider} history was reverted, but baton could not record the recovery marker: {error}. Rerun `baton rewind -t {} --turn {turn}` without --native to finish it.",
            &source.id[..8.min(source.id.len())]
        );
    }
    if let Err(error) = store.rewind_thread_keeping_provider_sessions(&source.id, turn) {
        anyhow::bail!(
            "{provider} history was reverted, but baton state was not: {error}. Rerun the same command to finish the store rewind."
        );
    }
    Ok(NativeRewindOutcome {
        provider_retry_skipped: false,
    })
}

async fn revert_native_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    from_turn: i64,
    recorder: ProcessRecorder,
) -> Result<bool> {
    match source.current_provider {
        ProviderId::Codex => revert_codex_session(store, home, source, from_turn, recorder).await,
        ProviderId::OpenCode => {
            revert_opencode_session(store, home, source, from_turn, recorder).await
        }
        other => anyhow::bail!("native rewind is implemented for codex and opencode, not {other}"),
    }
}

/// Revert the source OpenCode session before a completed turn. OpenCode's
/// revert stage cuts history at the user message id recorded as the turn's
/// provider id, and `files: false` leaves the working tree to Baton
/// checkpoints.
pub async fn revert_opencode_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    from_turn: i64,
    recorder: ProcessRecorder,
) -> Result<bool> {
    if source.current_provider != ProviderId::OpenCode {
        anyhow::bail!("opencode native rewind requires an opencode thread");
    }
    let session = store
        .get_provider_session(&source.id, ProviderId::OpenCode)?
        .ok_or_else(|| anyhow::anyhow!("source thread has no opencode session"))?;
    let message_id = opencode_revert_message_id(store, &source.id, from_turn)?;
    let provider_config = pinned_provider_config(store, home, source, ProviderId::OpenCode)?;
    let adapter = build_opencode_adapter_with_recorder(&PathBuf::from(&source.cwd), recorder);
    let mut adapter = adapter.lock().await;
    let result = adapter
        .revert_session(RevertSessionInput {
            session: NativeSessionRef {
                native_session_id: session.native_session_id,
                rollout_path: session.rollout_path,
            },
            before_turn_id: message_id,
            auth_env: provider_auth_env(&provider_config),
        })
        .await;
    let _ = adapter.dispose().await;
    result
}

fn opencode_revert_message_id(
    store: &BatonStore,
    thread_id: &str,
    from_turn: i64,
) -> Result<String> {
    let turn = store
        .get_turn_record(thread_id, from_turn)?
        .ok_or_else(|| anyhow::anyhow!("turn {from_turn} not found in thread"))?;
    if !turn.phase.is_terminal() {
        anyhow::bail!(
            "turn {from_turn} is not terminal; interrupt it or use the transcript rewind"
        );
    }
    turn.provider_turn_id.ok_or_else(|| {
        anyhow::anyhow!(
            "turn {from_turn} has no opencode message id; native rewind can only cut turns recorded after Baton captured OpenCode message ids"
        )
    })
}

/// Revert the source Codex session before a completed provider turn. The
/// caller must keep the provider session row when it rewinds Baton state.
pub async fn revert_codex_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    from_turn: i64,
    recorder: ProcessRecorder,
) -> Result<bool> {
    if source.current_provider != ProviderId::Codex {
        anyhow::bail!("native rewind is implemented for codex only");
    }
    let session = store
        .get_provider_session(&source.id, ProviderId::Codex)?
        .ok_or_else(|| anyhow::anyhow!("source thread has no codex session"))?;
    let turn = store
        .get_turn_record(&source.id, from_turn)?
        .ok_or_else(|| anyhow::anyhow!("turn {from_turn} not found in thread"))?;
    if !turn.phase.is_terminal() {
        anyhow::bail!(
            "turn {from_turn} is not terminal; interrupt it or use the transcript rewind"
        );
    }
    let before_turn_id = turn
        .provider_turn_id
        .ok_or_else(|| anyhow::anyhow!("turn {from_turn} has no codex provider turn id"))?;
    let provider_config = pinned_provider_config(store, home, source, ProviderId::Codex)?;
    let adapter = build_codex_adapter_with_recorder(&PathBuf::from(&source.cwd), recorder);
    let mut adapter = adapter.lock().await;
    let result = adapter
        .revert_session(RevertSessionInput {
            session: NativeSessionRef {
                native_session_id: session.native_session_id,
                rollout_path: session.rollout_path,
            },
            before_turn_id,
            auth_env: provider_auth_env(&provider_config),
        })
        .await;
    let _ = adapter.dispose().await;
    result
}

/// Ask Codex to compact its own native thread. The provider response is a
/// normal turn lifecycle with a context-compaction item; the adapter waits for
/// that turn to complete.
pub async fn compact_codex_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    recorder: ProcessRecorder,
) -> Result<crate::adapters::CompactOutcome> {
    if source.current_provider != ProviderId::Codex {
        anyhow::bail!("native compaction is implemented for codex only");
    }
    let session = store
        .get_provider_session(&source.id, ProviderId::Codex)?
        .ok_or_else(|| anyhow::anyhow!("source thread has no codex session"))?;
    let provider_config = pinned_provider_config(store, home, source, ProviderId::Codex)?;
    let adapter = build_codex_adapter_with_recorder(&PathBuf::from(&source.cwd), recorder);
    let mut adapter = adapter.lock().await;
    let result = adapter
        .compact_session(CompactSessionInput {
            thread_id: source.id.clone(),
            native_session_id: session.native_session_id,
            cwd: source.cwd.clone(),
            model: source
                .current_model
                .clone()
                .unwrap_or_else(|| provider_config.model.clone()),
            effort: source.reasoning_effort.clone(),
            permission_mode: source.permission_mode,
            auth_env: provider_auth_env(&provider_config),
        })
        .await;
    let _ = adapter.dispose().await;
    result
}

/// Ask Claude to compact its own native session. Claude treats `/compact` as
/// an ordinary user command on the resumed session and confirms the history
/// replacement with a compact boundary.
pub async fn compact_claude_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    recorder: ProcessRecorder,
) -> Result<crate::adapters::CompactOutcome> {
    if source.current_provider != ProviderId::Claude {
        anyhow::bail!("native claude compaction needs a claude thread");
    }
    let session = store
        .get_provider_session(&source.id, ProviderId::Claude)?
        .ok_or_else(|| anyhow::anyhow!("source thread has no claude session"))?;
    let provider_config = pinned_provider_config(store, home, source, ProviderId::Claude)?;
    let model = source
        .current_model
        .clone()
        .unwrap_or_else(|| provider_config.model.clone());
    let adapter = build_claude_adapter_with_recorder(&PathBuf::from(&source.cwd), recorder);
    let mut adapter = adapter.lock().await;
    let result = adapter
        .compact_session(CompactSessionInput {
            thread_id: source.id.clone(),
            native_session_id: session.native_session_id,
            cwd: source.cwd.clone(),
            model,
            effort: source.reasoning_effort.clone(),
            permission_mode: source.permission_mode,
            auth_env: provider_auth_env(&provider_config),
        })
        .await;
    let _ = adapter.dispose().await;
    result
}

/// Dispatch native compaction to the harness that owns the thread.
pub async fn compact_native_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    recorder: ProcessRecorder,
) -> Result<crate::adapters::CompactOutcome> {
    if let Some(agent) = droid_agent(home, &source.provider_key) {
        return compact_droid_session(store, source, &agent).await;
    }
    match source.current_provider {
        ProviderId::Codex => compact_codex_session(store, home, source, recorder).await,
        ProviderId::Claude => compact_claude_session(store, home, source, recorder).await,
        other => anyhow::bail!("{other} has no native compaction; use the stored summary"),
    }
}

/// Fork the source Codex session through an optional provider turn. Returns the
/// new native session id and the model used for the fork. The caller creates
/// the baton thread and attaches the session after this succeeds.
pub async fn fork_codex_session(
    store: &BatonStore,
    home: &Path,
    source: &ThreadRow,
    scope: NativeForkScope<'_>,
    recorder: ProcessRecorder,
) -> Result<Option<(String, String)>> {
    if source.current_provider != ProviderId::Codex {
        anyhow::bail!("native fork is implemented for codex only");
    }
    // A default fork rechecks the source before any provider work starts, so a
    // turn that opened after the cutoff was resolved is refused before a
    // native session exists.
    let through_turn = match scope {
        NativeForkScope::Latest { cutoff, identity } => {
            let current = store.latest_fork_cutoff(&source.id)?;
            if current.turn != cutoff || current.identity != identity {
                anyhow::bail!(
                    "source changed after the cutoff was resolved: latest reply turn is {}, fork used turn {cutoff}",
                    current.turn
                );
            }
            Some(cutoff)
        }
        NativeForkScope::Through(turn) => Some(turn),
        NativeForkScope::Whole => None,
    };
    let session = store
        .get_provider_session(&source.id, ProviderId::Codex)?
        .ok_or_else(|| anyhow::anyhow!("source thread has no codex session"))?;
    let provider_config = pinned_provider_config(store, home, source, ProviderId::Codex)?;
    let model = source
        .current_model
        .clone()
        .unwrap_or_else(|| provider_config.model.clone());
    let last_turn_id = store.fork_provider_turn_id(&source.id, through_turn)?;
    if through_turn.is_some() && last_turn_id.is_none() {
        anyhow::bail!("the selected turn has no codex provider turn id");
    }
    let adapter = build_codex_adapter_with_recorder(&PathBuf::from(&source.cwd), recorder);
    let mut adapter = adapter.lock().await;
    let native = adapter
        .fork_session(ForkSessionInput {
            cwd: source.cwd.clone(),
            model: model.clone(),
            session: NativeSessionRef {
                native_session_id: session.native_session_id,
                rollout_path: session.rollout_path,
            },
            auth_env: provider_auth_env(&provider_config),
            last_turn_id,
        })
        .await;
    let _ = adapter.dispose().await;
    let native = native?;
    Ok(native.map(|id| (id, model)))
}

/// Droid's ACP server has no compaction. Its stream-jsonrpc mode compacts a
/// saved session, and the live ACP process reads the compacted history on its
/// next turn. The exchange below mirrors that two-request protocol.
const DROID_COMPACT_MAX_LINE_BYTES: usize = 256 * 1024;
const DROID_COMPACT_TIMEOUT_SECS: u64 = 600;
const DROID_COMPACT_EXIT_GRACE_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DroidPhase {
    Loading,
    Compacting,
    Done,
}

#[derive(Debug, PartialEq, Eq)]
enum DroidStep {
    Write(String),
    Done { removed_count: Option<u64> },
    Failed(String),
}

/// A configured agent is Droid when its program is `droid` and its ACP entry
/// runs the `exec` subcommand. Leading arguments before `exec` are kept so a
/// wrapper program still runs.
fn is_droid_agent(agent: &crate::config::ConfiguredAgent) -> bool {
    Path::new(&agent.command)
        .file_stem()
        .and_then(|stem| stem.to_str())
        == Some("droid")
        && agent.args.iter().any(|arg| arg == "exec")
}

fn droid_agent(
    home: &Path,
    key: &crate::types::ProviderKey,
) -> Option<crate::config::ConfiguredAgent> {
    crate::config::configured_agents(home)
        .ok()?
        .get(key)
        .filter(|agent| is_droid_agent(agent))
        .cloned()
}

/// Whether this thread's configured agent can compact through Droid's
/// stream-jsonrpc side channel.
pub fn is_configured_droid_agent(home: &Path, key: &crate::types::ProviderKey) -> bool {
    droid_agent(home, key).is_some()
}

/// The side-channel arguments keep any wrapper prefix, replace the ACP entry
/// with the stream-jsonrpc entry, and run in the thread's directory.
fn droid_compact_args(agent: &crate::config::ConfiguredAgent, cwd: &str) -> Option<Vec<String>> {
    let exec = agent.args.iter().position(|arg| arg == "exec")?;
    let mut args = agent.args[..exec].to_vec();
    args.extend([
        "exec".to_string(),
        "--input-format".to_string(),
        "stream-jsonrpc".to_string(),
        "--output-format".to_string(),
        "stream-jsonrpc".to_string(),
        "--cwd".to_string(),
        cwd.to_string(),
    ]);
    Some(args)
}

fn droid_request(id: &str, method: &str, params: Value) -> String {
    let mut line = json!({
        "type": "request",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();
    line.push('\n');
    line
}

fn droid_error_text(error: &Value) -> String {
    match error {
        Value::String(text) if !text.is_empty() => text.clone(),
        Value::Object(map) => map
            .get("message")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "unknown error".to_string()),
        _ => "unknown error".to_string(),
    }
}

/// Loads the session, then compacts it only once the load has answered, because
/// Droid drops a compaction that arrives before its session is loaded.
struct DroidCompactionExchange {
    session_id: String,
    phase: DroidPhase,
}

impl DroidCompactionExchange {
    fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            phase: DroidPhase::Loading,
        }
    }

    fn open(&self) -> String {
        droid_request(
            "load",
            "droid.load_session",
            json!({ "sessionId": self.session_id }),
        )
    }

    /// Undefined when the message does not answer the current request.
    fn read_message(&mut self, message: &Value) -> Option<DroidStep> {
        if message.get("type").and_then(Value::as_str) != Some("response") {
            return None;
        }
        let id = message.get("id").and_then(Value::as_str)?;
        let failure = message.get("error").map(droid_error_text);
        if self.phase == DroidPhase::Loading && id == "load" {
            if let Some(failure) = failure {
                self.phase = DroidPhase::Done;
                return Some(DroidStep::Failed(format!(
                    "Droid could not open this chat to compact it: {failure}"
                )));
            }
            self.phase = DroidPhase::Compacting;
            return Some(DroidStep::Write(droid_request(
                "compact",
                "droid.compact_session",
                json!({}),
            )));
        }
        if self.phase != DroidPhase::Compacting || id != "compact" {
            return None;
        }
        self.phase = DroidPhase::Done;
        if let Some(failure) = failure {
            return Some(DroidStep::Failed(format!(
                "Droid could not compact this chat: {failure}"
            )));
        }
        let result = message.get("result");
        if let Some(new_session_id) = result
            .and_then(|result| result.get("newSessionId"))
            .and_then(Value::as_str)
        {
            if new_session_id != self.session_id {
                return Some(DroidStep::Failed(
                    "Droid moved the compacted chat to another session".to_string(),
                ));
            }
        }
        let removed_count = result
            .and_then(|result| result.get("removedCount"))
            .and_then(Value::as_u64);
        Some(DroidStep::Done { removed_count })
    }

    /// A load response can carry the whole session. Inspect the captured prefix
    /// instead of buffering the line; a notification is ignorable, anything else
    /// that answers is too large to trust.
    fn read_oversized_line(&mut self, prefix: &str) -> Option<DroidStep> {
        if prefix.contains("\"type\":\"notification\"")
            || prefix.contains("\"type\": \"notification\"")
        {
            return None;
        }
        self.phase = DroidPhase::Done;
        Some(DroidStep::Failed(
            "Droid returned a response too large to read while compacting".to_string(),
        ))
    }
}

async fn write_droid_line(
    stdin: &mut tokio::process::ChildStdin,
    line: &str,
    deadline: tokio::time::Instant,
) -> Result<()> {
    tokio::time::timeout_at(deadline, stdin.write_all(line.as_bytes()))
        .await
        .map_err(|_| anyhow::anyhow!("Droid compaction timed out"))??;
    tokio::time::timeout_at(deadline, stdin.flush())
        .await
        .map_err(|_| anyhow::anyhow!("Droid compaction timed out"))??;
    Ok(())
}

async fn read_bounded_stderr(mut stderr: tokio::process::ChildStderr, limit: usize) -> String {
    let mut tail = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                tail.extend_from_slice(&buffer[..read]);
                if tail.len() > limit {
                    let excess = tail.len() - limit;
                    tail.drain(..excess);
                }
            }
        }
    }
    String::from_utf8_lossy(&tail).to_string()
}

fn droid_compact_timeout() -> Duration {
    std::env::var("BATON_DROID_COMPACT_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DROID_COMPACT_TIMEOUT_SECS))
}

async fn run_droid_compaction(
    agent: &crate::config::ConfiguredAgent,
    args: &[String],
    cwd: &str,
    session_id: &str,
) -> Result<Option<u64>> {
    let mut command = tokio::process::Command::new(&agent.command);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in &agent.env {
        command.env(key, value);
    }
    crate::windows_path::bound_windows_child_path_tokio(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| anyhow::anyhow!("Droid compaction could not start: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("Droid compaction has no stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("Droid compaction has no stdout"))?;
    let stderr_task = child
        .stderr
        .take()
        .map(|stderr| tokio::spawn(read_bounded_stderr(stderr, 4096)));
    let secrets: Vec<String> = agent.env.values().cloned().collect();
    let deadline = tokio::time::Instant::now() + droid_compact_timeout();
    let mut exchange = DroidCompactionExchange::new(session_id);
    let open = exchange.open();
    let outcome = async {
        write_droid_line(&mut stdin, &open, deadline).await?;
        let mut reader = tokio::io::BufReader::new(stdout);
        let mut chunk = [0u8; 8192];
        let mut line = Vec::new();
        let mut prefix = Vec::new();
        let mut oversized = false;
        'lines: loop {
            let read = tokio::time::timeout_at(deadline, reader.read(&mut chunk))
                .await
                .map_err(|_| anyhow::anyhow!("Droid compaction timed out"))??;
            if read == 0 {
                anyhow::bail!("Droid compaction ended before it answered");
            }
            for &byte in &chunk[..read] {
                if byte == b'\n' {
                    let step = if oversized {
                        exchange.read_oversized_line(&String::from_utf8_lossy(&prefix))
                    } else {
                        match serde_json::from_str::<Value>(String::from_utf8_lossy(&line).trim()) {
                            Ok(message) => exchange.read_message(&message),
                            Err(_) => None,
                        }
                    };
                    line.clear();
                    prefix.clear();
                    oversized = false;
                    match step {
                        Some(DroidStep::Write(payload)) => {
                            write_droid_line(&mut stdin, &payload, deadline).await?
                        }
                        Some(DroidStep::Done { removed_count }) => break 'lines Ok(removed_count),
                        Some(DroidStep::Failed(message)) => anyhow::bail!(message),
                        None => {}
                    }
                } else {
                    if prefix.len() < 4096 {
                        prefix.push(byte);
                    }
                    if !oversized {
                        line.push(byte);
                        if line.len() > DROID_COMPACT_MAX_LINE_BYTES {
                            line.clear();
                            oversized = true;
                        }
                    }
                }
            }
        }
    }
    .await;
    drop(stdin);
    if outcome.is_err() {
        let _ = child.kill().await;
    }
    if tokio::time::timeout(
        Duration::from_secs(DROID_COMPACT_EXIT_GRACE_SECS),
        child.wait(),
    )
    .await
    .is_err()
    {
        let _ = child.kill().await;
    }
    let stderr_tail = match stderr_task {
        Some(task) => task.await.unwrap_or_default(),
        None => String::new(),
    };
    let stderr_tail = crate::redact::redact(&stderr_tail, &secrets)
        .trim()
        .to_string();
    match outcome {
        Ok(removed) => Ok(removed),
        Err(error) if stderr_tail.is_empty() => Err(error),
        Err(error) => Err(anyhow::anyhow!("{error}: {stderr_tail}")),
    }
}

async fn compact_droid_session(
    store: &BatonStore,
    source: &ThreadRow,
    agent: &crate::config::ConfiguredAgent,
) -> Result<crate::adapters::CompactOutcome> {
    let args = droid_compact_args(agent, &source.cwd)
        .ok_or_else(|| anyhow::anyhow!("{} is not a droid ACP agent", source.provider_key))?;
    let session = store
        .get_provider_session(&source.id, source.provider_key.clone())?
        .ok_or_else(|| anyhow::anyhow!("thread has no {} session", source.provider_key))?;
    let _removed =
        run_droid_compaction(agent, &args, &source.cwd, &session.native_session_id).await?;
    Ok(crate::adapters::CompactOutcome {
        compacted: true,
        before: None,
        after: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfiguredAgent;
    use crate::types::ProviderKey;
    use std::collections::BTreeMap;

    fn droid_agent_fixture(command: &str) -> ConfiguredAgent {
        ConfiguredAgent {
            key: ProviderKey::parse("droid").unwrap(),
            command: command.to_string(),
            args: vec![
                "exec".to_string(),
                "--output-format".to_string(),
                "acp".to_string(),
            ],
            env: BTreeMap::new(),
            model: None,
        }
    }

    #[test]
    fn droid_compact_args_replace_the_acp_entry_and_keep_the_wrapper() {
        let agent = droid_agent_fixture("droid");
        assert_eq!(
            droid_compact_args(&agent, "/work"),
            Some(vec![
                "exec".to_string(),
                "--input-format".to_string(),
                "stream-jsonrpc".to_string(),
                "--output-format".to_string(),
                "stream-jsonrpc".to_string(),
                "--cwd".to_string(),
                "/work".to_string(),
            ])
        );
        let wrapped = ConfiguredAgent {
            command: "my-wrapper".to_string(),
            args: vec![
                "--verbose".to_string(),
                "exec".to_string(),
                "--output-format".to_string(),
                "acp".to_string(),
            ],
            ..droid_agent_fixture("my-wrapper")
        };
        assert!(!is_droid_agent(&wrapped));
        let wrapped = ConfiguredAgent {
            command: "droid".to_string(),
            ..wrapped
        };
        assert!(is_droid_agent(&wrapped));
        assert_eq!(
            droid_compact_args(&wrapped, "/work").map(|args| args[0].clone()),
            Some("--verbose".to_string())
        );
        let plain = ConfiguredAgent {
            args: vec!["--acp".to_string()],
            ..droid_agent_fixture("droid")
        };
        assert!(!is_droid_agent(&plain));
        assert_eq!(droid_compact_args(&plain, "/work"), None);
    }

    #[test]
    fn a_droid_exchange_loads_then_compacts() {
        let mut exchange = DroidCompactionExchange::new("session-1");
        let open = exchange.open();
        assert!(open.contains("droid.load_session"), "{open}");
        assert!(open.contains("session-1"), "{open}");
        let step = exchange.read_message(&json!({
            "type": "response",
            "id": "load",
            "result": {},
        }));
        let Some(DroidStep::Write(compact)) = step else {
            panic!("the load response must write the compact request: {step:?}");
        };
        assert!(compact.contains("droid.compact_session"), "{compact}");
        assert_eq!(
            exchange.read_message(&json!({
                "type": "response",
                "id": "compact",
                "result": { "removedCount": 3 },
            })),
            Some(DroidStep::Done {
                removed_count: Some(3)
            })
        );
    }

    #[test]
    fn a_droid_load_error_names_the_chat() {
        let mut exchange = DroidCompactionExchange::new("session-1");
        let step = exchange.read_message(&json!({
            "type": "response",
            "id": "load",
            "error": { "message": "no such session" },
        }));
        let Some(DroidStep::Failed(message)) = step else {
            panic!("a load error must fail: {step:?}");
        };
        assert_eq!(
            message,
            "Droid could not open this chat to compact it: no such session"
        );
    }

    #[test]
    fn a_droid_compaction_moved_to_another_session_fails() {
        let mut exchange = DroidCompactionExchange::new("session-1");
        let step = exchange.read_message(&json!({
            "type": "response",
            "id": "load",
            "result": {},
        }));
        assert!(matches!(step, Some(DroidStep::Write(_))));
        let step = exchange.read_message(&json!({
            "type": "response",
            "id": "compact",
            "result": { "newSessionId": "session-2" },
        }));
        let Some(DroidStep::Failed(message)) = step else {
            panic!("a moved session must fail: {step:?}");
        };
        assert!(message.contains("another session"), "{message}");
    }

    #[test]
    fn a_droid_notification_is_ignored() {
        let mut exchange = DroidCompactionExchange::new("session-1");
        assert_eq!(
            exchange.read_message(&json!({
                "type": "notification",
                "method": "droid.progress",
            })),
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_droid_side_channel_runs_load_then_compact() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("capture.txt");
        let script = dir.path().join("droid");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
set -eu
read -r first
printf '%s\n' "$first" >> '{capture}'
printf '%s\n' '{{"type":"response","id":"load","result":{{}}}}'
read -r second
printf '%s\n' "$second" >> '{capture}'
printf '%s\n' '{{"type":"response","id":"compact","result":{{"removedCount":2}}}}'
"#,
                capture = capture.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let agent = droid_agent_fixture(&script.to_string_lossy());
        let cwd = dir.path().to_string_lossy().to_string();
        let args = droid_compact_args(&agent, &cwd).unwrap();
        assert_eq!(
            run_droid_compaction(&agent, &args, &cwd, "session-1")
                .await
                .unwrap(),
            Some(2)
        );
        let captured = std::fs::read_to_string(&capture).unwrap();
        assert!(captured.contains("droid.load_session"), "{captured}");
        assert!(captured.contains("droid.compact_session"), "{captured}");
        assert!(captured.contains("session-1"), "{captured}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_droid_load_failure_reports_the_stderr_tail() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("droid");
        std::fs::write(
            &script,
            r#"#!/bin/sh
set -eu
read -r first
printf 'load failed: no session\n' >&2
printf '%s\n' '{"type":"response","id":"load","error":{"message":"no session"}}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let agent = droid_agent_fixture(&script.to_string_lossy());
        let cwd = dir.path().to_string_lossy().to_string();
        let args = droid_compact_args(&agent, &cwd).unwrap();
        let error = run_droid_compaction(&agent, &args, &cwd, "session-1")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("could not open this chat"), "{error}");
        assert!(error.contains("load failed: no session"), "{error}");
    }

    use crate::store::NewThread;
    use std::sync::Mutex;

    #[test]
    fn the_opencode_command_receives_the_recipe_environment() {
        let command = opencode_command(
            1234,
            "pw",
            &[("OPENCODE_API_KEY".to_string(), "recipe-key".to_string())],
            None,
        );
        let envs: Vec<_> = command.as_std().get_envs().collect();
        assert!(
            envs.iter().any(|(name, value)| {
                *name == std::ffi::OsStr::new("OPENCODE_API_KEY")
                    && *value == Some(std::ffi::OsStr::new("recipe-key"))
            }),
            "{envs:?}"
        );
    }

    #[test]
    fn an_override_program_uses_its_own_identity() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("wrapper");
        std::fs::write(&path, b"codex-wrapper").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let identity =
            codex_cli_identity(&path.to_string_lossy()).expect("the wrapper has an identity");
        assert!(identity.contains("wrapper"), "{identity}");
        assert!(codex_cli_identity("/missing/codex-wrapper").is_none());
    }

    #[test]
    fn a_replaced_cli_file_changes_its_identity() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("codex");
        std::fs::write(&path, b"one").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let first = cli_identity_for(&path).expect("the CLI file has an identity");
        std::fs::write(&path, b"two-two").unwrap();
        let second = cli_identity_for(&path).expect("the replaced CLI file has an identity");
        assert_ne!(
            first, second,
            "a rewritten CLI file must change its identity"
        );
        assert!(
            cli_identity_for(&root.path().join("absent")).is_none(),
            "a missing CLI file has no identity"
        );
    }

    #[test]
    fn a_native_session_requires_the_active_profile() {
        let session = crate::store::ProviderSessionRow {
            thread_id: "t".to_string(),
            provider: crate::types::ProviderKey::from_stored("codex"),
            native_session_id: "s".to_string(),
            model: None,
            rollout_path: None,
            updated_at: "now".to_string(),
            profile: Some("work".to_string()),
            covered_turn: 0,
        };
        assert!(ensure_session_profile(ProviderId::Codex, &session, Some("work")).is_ok());
        let error = ensure_session_profile(ProviderId::Codex, &session, Some("personal"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("opened with profile work"), "{error}");
        assert!(error.contains("active profile is personal"), "{error}");

        let default = crate::store::ProviderSessionRow {
            profile: None,
            ..session
        };
        assert!(ensure_session_profile(ProviderId::Codex, &default, None).is_ok());
        assert!(ensure_session_profile(ProviderId::Codex, &default, Some("work")).is_err());
    }

    #[tokio::test]
    async fn native_fork_rejects_unsupported_providers_and_missing_sessions() {
        let store = BatonStore::memory().unwrap();
        let cursor = store
            .create_thread(NewThread {
                title: "cursor".to_string(),
                cwd: "/tmp/project".to_string(),
                provider_key: None,
                current_provider: ProviderId::Cursor,
                current_model: None,
            })
            .unwrap();
        let error = fork_native_session(
            &store,
            Path::new("/tmp"),
            &cursor,
            NativeForkScope::Whole,
            ProcessRecorder::disabled(),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("cursor has no native fork"),
            "{error}"
        );

        let opencode = store
            .create_thread(NewThread {
                title: "opencode".to_string(),
                cwd: "/tmp/project".to_string(),
                provider_key: None,
                current_provider: ProviderId::OpenCode,
                current_model: None,
            })
            .unwrap();
        let error = fork_native_session(
            &store,
            Path::new("/tmp"),
            &opencode,
            NativeForkScope::Whole,
            ProcessRecorder::disabled(),
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("source thread has no opencode session"));
    }

    #[tokio::test]
    async fn native_fork_latest_scope_rechecks_the_source_before_provider_work() {
        use crate::types::TurnPhase;

        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "codex".to_string(),
                cwd: "/tmp/project".to_string(),
                provider_key: None,
                current_provider: ProviderId::Codex,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(&thread.id, 1, "user", Some("codex"), None, "prompt")
            .unwrap();
        store
            .add_message(&thread.id, 1, "assistant", Some("codex"), None, "reply")
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::Codex, None)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
            .unwrap();
        let cutoff = store.latest_fork_cutoff(&thread.id).unwrap();

        store
            .add_message(&thread.id, 2, "user", Some("codex"), None, "second prompt")
            .unwrap();
        store
            .add_message(
                &thread.id,
                2,
                "assistant",
                Some("codex"),
                None,
                "second reply",
            )
            .unwrap();
        store
            .start_turn_record(&thread.id, 2, ProviderId::Codex, None)
            .unwrap();
        store
            .finish_turn_record(&thread.id, 2, TurnPhase::Completed, None)
            .unwrap();

        let error = fork_native_session(
            &store,
            Path::new("/tmp"),
            &thread,
            NativeForkScope::Latest {
                cutoff: cutoff.turn,
                identity: &cutoff.identity,
            },
            ProcessRecorder::disabled(),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("source changed after the cutoff was resolved"),
            "{error}"
        );

        let fresh = store.latest_fork_cutoff(&thread.id).unwrap();
        let error = fork_native_session(
            &store,
            Path::new("/tmp"),
            &thread,
            NativeForkScope::Latest {
                cutoff: fresh.turn,
                identity: &fresh.identity,
            },
            ProcessRecorder::disabled(),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("source thread has no codex session"),
            "{error}"
        );
    }

    #[test]
    fn opencode_native_rewind_requires_the_turn_message_id() {
        use crate::types::TurnPhase;

        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "opencode".to_string(),
                cwd: "/tmp/project".to_string(),
                provider_key: None,
                current_provider: ProviderId::OpenCode,
                current_model: None,
            })
            .unwrap();
        store
            .start_turn_record(&thread.id, 1, ProviderId::OpenCode, Some("model"))
            .unwrap();
        store
            .finish_turn_record(&thread.id, 1, TurnPhase::Completed, None)
            .unwrap();
        store.set_turn_provider_id(&thread.id, 1, "msg_1").unwrap();
        assert_eq!(
            opencode_revert_message_id(&store, &thread.id, 1).unwrap(),
            "msg_1"
        );

        store
            .start_turn_record(&thread.id, 2, ProviderId::OpenCode, Some("model"))
            .unwrap();
        store
            .finish_turn_record(&thread.id, 2, TurnPhase::Completed, None)
            .unwrap();
        let error = opencode_revert_message_id(&store, &thread.id, 2).unwrap_err();
        assert!(
            error.to_string().contains("no opencode message id"),
            "{error}"
        );

        store
            .start_turn_record(&thread.id, 3, ProviderId::OpenCode, Some("model"))
            .unwrap();
        store.set_turn_provider_id(&thread.id, 3, "msg_3").unwrap();
        let error = opencode_revert_message_id(&store, &thread.id, 3).unwrap_err();
        assert!(error.to_string().contains("not terminal"), "{error}");
    }

    #[test]
    fn pending_opencode_native_rewind_finishes_the_store_without_the_provider() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "rewind".to_string(),
                cwd: "/tmp/project".to_string(),
                provider_key: None,
                current_provider: ProviderId::OpenCode,
                current_model: None,
            })
            .unwrap();
        store
            .add_message(&thread.id, 1, "user", None, None, "keep")
            .unwrap();
        store
            .add_message(&thread.id, 2, "user", None, None, "remove")
            .unwrap();
        store
            .set_native_rewind_pending(&thread.id, ProviderId::OpenCode, 2)
            .unwrap();
        let recorder_store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let recorder = ProcessRecorder::new(recorder_store, thread.cwd.clone());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = runtime
            .block_on(rewind_to_turn(
                &store,
                Path::new("/tmp"),
                &thread,
                2,
                recorder,
            ))
            .unwrap();
        assert!(outcome.provider_retry_skipped);
        assert!(store.native_rewind_pending(&thread.id).unwrap().is_none());
        assert_eq!(store.list_messages(&thread.id).unwrap().len(), 1);
    }

    #[test]
    fn pending_native_rewind_finishes_the_store_without_the_provider() {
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
            .add_message(&thread.id, 1, "user", None, None, "keep")
            .unwrap();
        store
            .add_message(&thread.id, 2, "user", None, None, "remove")
            .unwrap();
        store
            .set_native_rewind_pending(&thread.id, ProviderId::Codex, 2)
            .unwrap();
        let recorder_store = Arc::new(Mutex::new(BatonStore::memory().unwrap()));
        let recorder = ProcessRecorder::new(recorder_store, thread.cwd.clone());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = runtime
            .block_on(rewind_to_turn(
                &store,
                Path::new("/tmp"),
                &thread,
                2,
                recorder,
            ))
            .unwrap();
        assert!(outcome.provider_retry_skipped);
        assert!(store.native_rewind_pending(&thread.id).unwrap().is_none());
        let messages = store.list_messages(&thread.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "keep");
    }

    #[test]
    fn native_paths_name_a_configured_agent() {
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(NewThread {
                title: "agent".to_string(),
                cwd: "/tmp/project".to_string(),
                provider_key: Some(crate::types::ProviderKey::from_stored("my-agent")),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let fork_error = runtime
            .block_on(fork_native_session(
                &store,
                Path::new("/tmp"),
                &thread,
                NativeForkScope::Whole,
                ProcessRecorder::disabled(),
            ))
            .unwrap_err();
        assert!(
            fork_error
                .to_string()
                .contains("my-agent has no native fork"),
            "{fork_error}"
        );
        let rewind_error = runtime
            .block_on(rewind_to_turn(
                &store,
                Path::new("/tmp"),
                &thread,
                1,
                ProcessRecorder::disabled(),
            ))
            .unwrap_err();
        assert!(
            rewind_error
                .to_string()
                .contains("my-agent has no native rewind"),
            "{rewind_error}"
        );
        assert!(
            rewind_error.to_string().contains("codex and opencode"),
            "{rewind_error}"
        );
    }
}
