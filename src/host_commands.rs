//! Mutating commands used by the browser surface.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::audit::{self, AuditAction};
use crate::config::{self, AuthMode};
use crate::serve::EnginePool;
use crate::store::{BatonStore, NewThread, ThreadRow};
use crate::types::{ProviderId, ProviderKey};

fn args(value: &Value) -> Result<&serde_json::Map<String, Value>, Value> {
    value.get("args").and_then(Value::as_object).ok_or_else(|| {
        crate::serve::error_response(Value::Null, "malformed_line", "args must be an object")
    })
}

pub fn thread_json(thread: &ThreadRow) -> Value {
    json!({
        "id": thread.id,
        "title": thread.title,
        "cwd": thread.cwd,
        "provider": thread.provider_key.as_str(),
        "model": thread.current_model,
        "effort": thread.reasoning_effort,
        "running_turns": 0,
    })
}

pub fn set_api_key(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    let args = match args(value) {
        Ok(args) => args,
        Err(mut error) => {
            error["id"] = id;
            return error;
        }
    };
    let provider = match args
        .get("provider")
        .and_then(Value::as_str)
        .and_then(ProviderId::parse)
    {
        Some(provider) => provider,
        None => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "auth-api-key args.provider must be a built-in harness",
            )
        }
    };
    let key = match args.get("key").and_then(Value::as_str) {
        Some(key) => match config::normalize_inline_api_key(key) {
            Ok(Some(key)) => key,
            Ok(None) => {
                return crate::serve::error_response(
                    id,
                    "malformed_line",
                    "auth-api-key args.key must not be empty",
                )
            }
            Err(error) => {
                return crate::serve::error_response(id, "malformed_line", error.to_string())
            }
        },
        None => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "auth-api-key args.key is required",
            )
        }
    };
    let write = config::update_config_file(home, true, |file| {
        let entry = config::provider_auth_entry_mut(file, provider);
        entry.api_key = Some(key.clone());
        entry.mode = Some(AuthMode::Api);
        Ok(())
    });
    if let Err(error) = write {
        return crate::serve::error_response(id, "internal", error.to_string());
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    let event = audit::grant_event(
        grant_id,
        &environment,
        Some(provider.as_str()),
        None,
        AuditAction::SettingsWrite,
        &json!({"provider": provider.as_str(), "mode": "api"}),
    );
    if let Ok(event) = event {
        let _ = store.append_audit_event(&event);
    }
    crate::serve::response(id, json!({"provider": provider.as_str(), "mode": "api"}))
}

pub fn create_thread(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    let args = match args(value) {
        Ok(args) => args,
        Err(mut error) => {
            error["id"] = id;
            return error;
        }
    };
    let cwd = match args.get("cwd").and_then(Value::as_str) {
        Some(cwd) if !cwd.is_empty() => PathBuf::from(cwd),
        _ => std::env::current_dir().unwrap_or_else(|_| home.to_path_buf()),
    };
    let cwd = match std::fs::canonicalize(&cwd) {
        Ok(cwd) if cwd.is_dir() => cwd,
        _ => {
            return crate::serve::error_response(
                id,
                "wrong_project",
                format!("{} is not a directory", cwd.display()),
            )
        }
    };
    let provider_key = match args
        .get("provider")
        .and_then(Value::as_str)
        .and_then(ProviderKey::parse)
    {
        Some(provider) => provider,
        None => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "thread-create args.provider is required",
            )
        }
    };
    let builtin = provider_key.builtin();
    let model = match args.get("model").and_then(Value::as_str) {
        Some(model) if !model.is_empty() && model.chars().count() <= 256 => Some(model.to_string()),
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "thread-create args.model is invalid",
            )
        }
        None => match builtin {
            Some(provider) => Some(
                config::resolve_config(home, &cwd)
                    .for_provider(provider)
                    .model
                    .clone(),
            ),
            None => config::configured_agents(home).ok().and_then(|agents| {
                agents
                    .get(&provider_key)
                    .and_then(|agent| agent.model.clone())
            }),
        },
    };
    let effort = match args.get("effort").and_then(Value::as_str) {
        Some(effort) if crate::types::effort_values(&provider_key).contains(&effort) => {
            Some(effort.to_string())
        }
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "thread-create args.effort is not offered by this harness",
            )
        }
        None => None,
    };
    let title = match args.get("title").and_then(Value::as_str) {
        Some(title) if !title.trim().is_empty() && title.chars().count() <= 200 => {
            title.trim().to_string()
        }
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "thread-create args.title is invalid",
            )
        }
        None => "Browser thread".to_string(),
    };
    let thread = match store.create_thread(NewThread {
        title,
        cwd: cwd.to_string_lossy().to_string(),
        current_provider: builtin.unwrap_or(ProviderId::Codex),
        provider_key: Some(provider_key.clone()),
        current_model: model,
    }) {
        Ok(thread) => thread,
        Err(error) => return crate::serve::error_response(id, "internal", error.to_string()),
    };
    if let Some(effort) = effort.as_deref() {
        if let Err(error) = store.set_thread_effort(&thread.id, Some(effort)) {
            return crate::serve::error_response(id, "internal", error.to_string());
        }
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        AuditAction::ThreadCreate,
        &json!({
            "provider": provider_key.as_str(),
            "model": thread.current_model,
            "effort": effort,
            "cwd": thread.cwd,
        }),
    ) {
        if let Err(error) = store.append_audit_event(&event) {
            return crate::serve::error_response(id, "internal", error.to_string());
        }
    }
    let mut thread = thread;
    thread.reasoning_effort = effort;
    crate::serve::response(id, json!({ "thread": thread_json(&thread) }))
}
