//! Mutating commands used by the browser surface.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::audit::{self, AuditAction};
use crate::config::{self, AuthMode};
use crate::serve::EnginePool;
use crate::store::{BatonStore, GrantSummary, NewThread, ThreadRow};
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
        "permission_mode": thread.permission_mode.as_str(),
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

fn git_config_value(cwd: &Path, key: &str) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .arg("config")
        .arg("--get")
        .arg(key)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn git_settings_payload(cwd: &Path) -> Value {
    json!({
        "cwd": cwd.to_string_lossy(),
        "name": git_config_value(cwd, "user.name").unwrap_or_default(),
        "email": git_config_value(cwd, "user.email").unwrap_or_default(),
        "default_branch": git_config_value(cwd, "init.defaultBranch").unwrap_or_default(),
    })
}

fn git_cwd(id: Value, value: &Value) -> Result<PathBuf, Value> {
    let args = match args(value) {
        Ok(args) => args,
        Err(mut error) => {
            error["id"] = id;
            return Err(error);
        }
    };
    let cwd = match args.get("cwd").and_then(Value::as_str) {
        Some(cwd) if !cwd.trim().is_empty() => PathBuf::from(cwd),
        _ => {
            return Err(crate::serve::error_response(
                id,
                "malformed_line",
                "git-settings args.cwd is required",
            ));
        }
    };
    let cwd = match std::fs::canonicalize(&cwd) {
        Ok(cwd) if cwd.is_dir() => cwd,
        _ => {
            return Err(crate::serve::error_response(
                id,
                "wrong_project",
                "git-settings cwd is not a directory",
            ));
        }
    };
    let repo = std::process::Command::new("git")
        .arg("-C")
        .arg(&cwd)
        .args(["rev-parse", "--git-dir"])
        .output();
    if !repo.is_ok_and(|output| output.status.success()) {
        return Err(crate::serve::error_response(
            id,
            "wrong_project",
            "git-settings cwd is not a git repository",
        ));
    }
    Ok(cwd)
}

pub fn git_settings(id: Value, value: &Value) -> Value {
    match git_cwd(id.clone(), value) {
        Ok(cwd) => crate::serve::response(id, git_settings_payload(&cwd)),
        Err(error) => error,
    }
}

fn valid_git_setting(value: &str, max: usize) -> bool {
    value.len() <= max && !value.chars().any(char::is_control)
}

pub fn set_git_settings(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    let cwd = match git_cwd(id.clone(), value) {
        Ok(cwd) => cwd,
        Err(error) => return error,
    };
    let args = match args(value) {
        Ok(args) => args,
        Err(mut error) => {
            error["id"] = id;
            return error;
        }
    };
    let mut updates = Vec::new();
    for (key, arg, max) in [
        ("user.name", "name", 128),
        ("user.email", "email", 254),
        ("init.defaultBranch", "default_branch", 128),
    ] {
        let Some(raw) = args.get(arg) else {
            continue;
        };
        let Some(raw) = raw.as_str() else {
            return crate::serve::error_response(
                id,
                "malformed_line",
                format!("git-settings-set args.{arg} must be a string"),
            );
        };
        let value = raw.trim();
        if !valid_git_setting(value, max) {
            return crate::serve::error_response(
                id,
                "malformed_line",
                format!("git-settings-set args.{arg} is invalid"),
            );
        }
        if arg == "default_branch" && !value.is_empty() {
            let valid = std::process::Command::new("git")
                .arg("check-ref-format")
                .arg("--branch")
                .arg(value)
                .output();
            if !valid.is_ok_and(|output| output.status.success()) {
                return crate::serve::error_response(
                    id,
                    "malformed_line",
                    "git-settings-set args.default_branch is not a valid branch name",
                );
            }
        }
        updates.push((key, value));
    }
    for (key, value) in updates {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(&cwd).arg("config").arg("--local");
        let status = if value.is_empty() {
            command.arg("--unset-all").arg("--").arg(key).status()
        } else {
            command.arg("--").arg(key).arg(value).status()
        };
        match status {
            Ok(status) if status.success() || (value.is_empty() && status.code() == Some(5)) => {}
            Ok(_) => {
                return crate::serve::error_response(
                    id,
                    "internal",
                    format!("git config could not write {key}"),
                );
            }
            Err(error) => return crate::serve::error_response(id, "internal", error.to_string()),
        }
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        grant_id,
        &environment,
        None,
        None,
        AuditAction::SettingsWrite,
        &json!({"cwd": cwd.to_string_lossy(), "keys": ["user.name", "user.email", "init.defaultBranch"]}),
    ) {
        let _ = store.append_audit_event(&event);
    }
    crate::serve::response(id, git_settings_payload(&cwd))
}

pub fn use_profile(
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
                "profile-use args.provider must be a built-in harness",
            )
        }
    };
    let requested = args
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("default");
    if requested != "default" && !config::is_safe_profile_name(requested) {
        return crate::serve::error_response(
            id,
            "malformed_line",
            "profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit",
        );
    }
    let key = crate::profile_cooldown::key(requested);
    let now = chrono::Utc::now().timestamp();
    let cooldowns = store.list_profile_cooldowns().unwrap_or_default();
    let file = config::load_config_file(home).unwrap_or_default();
    if let Some(until) = crate::profile_cooldown::active_with_config(
        &cooldowns,
        provider,
        now,
        &file,
        &crate::paths::codex_global_home(),
    )
    .get(key)
    {
        let reset = chrono::DateTime::from_timestamp(*until, 0)
            .map(|value| value.to_rfc3339())
            .unwrap_or_else(|| until.to_string());
        return crate::serve::error_response(
            id,
            "profile_cooling",
            format!("{provider} profile {requested} is cooling until {reset}"),
        );
    }
    let selection = (requested != "default").then_some(requested);
    if let Err(error) = config::update_config_file(home, true, |file| {
        config::set_active_profile(file, provider, selection)
    }) {
        return crate::serve::error_response(id, "malformed_line", error.to_string());
    }
    let _ = store.clear_profile_signed_out(provider, key);
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        grant_id,
        &environment,
        Some(provider.as_str()),
        None,
        AuditAction::SettingsWrite,
        &json!({"provider": provider.as_str(), "profile": requested}),
    ) {
        let _ = store.append_audit_event(&event);
    }
    let cwd = args
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.to_path_buf());
    crate::serve::response(id, crate::host_catalog::profiles(home, &cwd, store))
}

pub fn create_thread(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &GrantSummary,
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
        // A browser thread without an explicit model inherits the resolved
        // profile/provider default, so a later profile or config edit applies.
        None => match builtin {
            Some(_) => None,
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
    let permission_mode = match args.get("permission_mode") {
        Some(Value::String(mode)) => match crate::types::PermissionMode::parse(mode) {
            Some(parsed) => {
                let ceiling = crate::types::PermissionMode::parse(&grant.permission_ceiling)
                    .unwrap_or(crate::types::PermissionMode::Default);
                if !parsed.within_ceiling(ceiling) {
                    return crate::serve::error_response(
                        id,
                        "ceiling",
                        format!("{parsed} is above the grant ceiling {ceiling}"),
                    );
                }
                Some(parsed)
            }
            None => {
                return crate::serve::error_response(
                    id,
                    "malformed_line",
                    "thread-create args.permission_mode is invalid",
                )
            }
        },
        Some(Value::Null) | None => None,
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "thread-create args.permission_mode is invalid",
            )
        }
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
    if let Some(mode) = permission_mode {
        if let Err(error) = store.set_thread_permission_mode(&thread.id, mode) {
            return crate::serve::error_response(id, "internal", error.to_string());
        }
    }
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        &grant.grant_id,
        &environment,
        Some(&thread.id),
        Some(&thread.id),
        AuditAction::ThreadCreate,
        &json!({
            "provider": provider_key.as_str(),
            "model": thread.current_model,
            "effort": effort,
            "permission_mode": permission_mode.map(|mode| mode.as_str()).unwrap_or("default"),
            "cwd": thread.cwd,
        }),
    ) {
        if let Err(error) = store.append_audit_event(&event) {
            return crate::serve::error_response(id, "internal", error.to_string());
        }
    }
    let mut thread = thread;
    thread.reasoning_effort = effort;
    if let Some(mode) = permission_mode {
        thread.permission_mode = mode;
    }
    crate::serve::response(id, json!({ "thread": thread_json(&thread) }))
}

fn resolve_git_target_cwd(
    store: &BatonStore,
    grant: &GrantSummary,
    id: Value,
    args: &serde_json::Map<String, Value>,
) -> Result<(PathBuf, Option<String>), Value> {
    let thread_id = args
        .get("thread")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let (raw_cwd, thread_ref) = if let Some(thread_id) = thread_id {
        match store.get_thread(thread_id) {
            Ok(Some(thread)) => (PathBuf::from(thread.cwd), Some(thread.id)),
            Ok(None) => {
                return Err(crate::serve::error_response(
                    id,
                    "not_found",
                    format!("no thread matches {thread_id}"),
                ))
            }
            Err(error) => {
                return Err(crate::serve::error_response(
                    id,
                    "internal",
                    error.to_string(),
                ))
            }
        }
    } else if let Some(cwd) = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        (PathBuf::from(cwd), None)
    } else {
        match std::env::current_dir() {
            Ok(cwd) => (cwd, None),
            Err(error) => {
                return Err(crate::serve::error_response(
                    id,
                    "internal",
                    error.to_string(),
                ))
            }
        }
    };
    let cwd = std::fs::canonicalize(&raw_cwd).unwrap_or(raw_cwd);
    if !crate::grants::allows_project(&grant.project_allowlist, &cwd) {
        return Err(crate::serve::error_response(
            id,
            "not_permitted",
            format!("the grant does not allow project {}", cwd.display()),
        ));
    }
    Ok((cwd, thread_ref))
}

pub fn git_checks(store: &BatonStore, grant: &GrantSummary, id: Value, value: &Value) -> Value {
    let args = match args(value) {
        Ok(args) => args,
        Err(mut error) => {
            error["id"] = id;
            return error;
        }
    };
    let (cwd, _thread_id) = match resolve_git_target_cwd(store, grant, id.clone(), args) {
        Ok(target) => target,
        Err(response) => return response,
    };
    match crate::git_workflow::checks(&cwd) {
        Ok(report) => {
            let forge = match report.pr.forge {
                crate::git_workflow::Forge::GitHub => "github",
                crate::git_workflow::Forge::GitLab => "gitlab",
            };
            let checks: Vec<Value> = report
                .checks
                .iter()
                .map(|check| {
                    json!({
                        "name": check.name,
                        "state": check.state,
                        "bucket": check.bucket,
                        "description": check.description,
                        "link": check.link,
                    })
                })
                .collect();
            crate::serve::response(
                id,
                json!({
                    "cwd": cwd.display().to_string(),
                    "forge": forge,
                    "pr": {
                        "number": report.pr.number,
                        "title": report.pr.title,
                        "url": report.pr.url,
                        "state": report.pr.state,
                        "mergeable": report.pr.mergeable,
                        "head_ref": report.pr.head_ref,
                        "draft": report.pr.draft,
                    },
                    "checks": checks,
                    "error": Value::Null,
                }),
            )
        }
        Err(error) => crate::serve::response(
            id,
            json!({
                "cwd": cwd.display().to_string(),
                "forge": Value::Null,
                "pr": Value::Null,
                "checks": [],
                "error": error.to_string(),
            }),
        ),
    }
}

pub fn git_commit(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &GrantSummary,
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
    let (cwd, thread_id) = match resolve_git_target_cwd(store, grant, id.clone(), args) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let mode = match args.get("mode").and_then(Value::as_str).unwrap_or("all") {
        "all" => crate::git_workflow::CommitMode::All,
        "staged" => crate::git_workflow::CommitMode::Staged,
        _ => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-commit args.mode must be all or staged",
            )
        }
    };
    let message = match args.get("message") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.as_str()),
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-commit args.message must be a string",
            )
        }
    };
    let plan = match crate::git_workflow::plan_commit(&cwd, mode, message) {
        Ok(plan) => plan,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    let outcome = match crate::git_workflow::commit(&plan) {
        Ok(outcome) => outcome,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        &grant.grant_id,
        &environment,
        thread_id.as_deref(),
        Some(&cwd.display().to_string()),
        AuditAction::GitCommit,
        &json!({
            "sha": outcome.sha,
            "files": outcome.files,
            "mode": match mode {
                crate::git_workflow::CommitMode::All => "all",
                crate::git_workflow::CommitMode::Staged => "staged",
            },
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    crate::serve::response(
        id,
        json!({
            "sha": outcome.sha,
            "files": outcome.files,
            "message": outcome.message,
            "branch": plan.branch,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[test]
    fn git_settings_read_and_write_local_identity() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        git(repo, &["init", "-q"]);
        let store = BatonStore::memory().unwrap();
        let response = set_git_settings(
            &store,
            None,
            "grant",
            json!(1),
            &json!({"args": {
                "cwd": repo,
                "name": "Baton Test",
                "email": "baton@example.com",
                "default_branch": "main"
            }}),
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(git(repo, &["config", "--local", "user.name"]), "Baton Test");
        assert_eq!(
            git(repo, &["config", "--local", "user.email"]),
            "baton@example.com"
        );
        assert_eq!(
            git(repo, &["config", "--local", "init.defaultBranch"]),
            "main"
        );
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "settings.write"));

        let read = git_settings(json!(2), &json!({"args": {"cwd": repo}}));
        assert_eq!(read["result"]["name"], "Baton Test");
        assert_eq!(read["result"]["email"], "baton@example.com");
        assert_eq!(read["result"]["default_branch"], "main");

        let cleared = set_git_settings(
            &store,
            None,
            "grant",
            json!(3),
            &json!({"args": {"cwd": repo, "name": ""}}),
        );
        assert_eq!(cleared["ok"], true, "{cleared}");
        let unset = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["config", "--local", "--get", "user.name"])
            .output()
            .unwrap();
        assert!(!unset.status.success());
        assert!(unset.stdout.is_empty());
    }

    #[test]
    fn git_settings_refuse_a_non_repository_and_an_invalid_branch() {
        let temp = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let not_repo = git_settings(json!(1), &json!({"args": {"cwd": temp.path()}}));
        assert_eq!(not_repo["error"]["code"], "wrong_project");

        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        let invalid = set_git_settings(
            &store,
            None,
            "grant",
            json!(2),
            &json!({"args": {
                "cwd": repo,
                "name": "Must Not Land",
                "default_branch": "bad branch"
            }}),
        );
        assert_eq!(invalid["error"]["code"], "malformed_line");
        let unset = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["config", "--local", "--get", "user.name"])
            .output()
            .unwrap();
        assert!(!unset.status.success());
        assert!(unset.stdout.is_empty());
    }

    fn write_config(home: &Path) {
        std::fs::write(
            home.join("config.json"),
            r#"{
                "profiles": {
                    "codex": {
                        "work": {"mode": "subscription"},
                        "personal": {"mode": "api", "apiKey": "profile-secret"}
                    }
                }
            }"#,
        )
        .unwrap();
    }

    #[test]
    fn profile_use_updates_the_global_choice_and_refuses_cooling() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        write_config(home);
        let store = BatonStore::memory().unwrap();
        let work = use_profile(
            home,
            &store,
            None,
            "grant",
            json!(1),
            &json!({"args": {"provider": "codex", "profile": "work"}}),
        );
        assert_eq!(work["ok"], true, "{work}");
        assert_eq!(
            config::active_profile_name(
                &config::load_config_file(home).unwrap(),
                ProviderId::Codex
            )
            .as_deref(),
            Some("work")
        );
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "settings.write"));

        let until = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        store
            .set_profile_cooldown(ProviderId::Codex, "personal", &until)
            .unwrap();
        let cooling = use_profile(
            home,
            &store,
            None,
            "grant",
            json!(2),
            &json!({"args": {"provider": "codex", "profile": "personal"}}),
        );
        assert_eq!(cooling["error"]["code"], "profile_cooling");
        assert_eq!(
            config::active_profile_name(
                &config::load_config_file(home).unwrap(),
                ProviderId::Codex
            )
            .as_deref(),
            Some("work")
        );

        let default = use_profile(
            home,
            &store,
            None,
            "grant",
            json!(3),
            &json!({"args": {"provider": "codex", "profile": "default"}}),
        );
        assert_eq!(default["ok"], true, "{default}");
        assert_eq!(
            config::active_profile_name(
                &config::load_config_file(home).unwrap(),
                ProviderId::Codex
            ),
            None
        );

        let missing = use_profile(
            home,
            &store,
            None,
            "grant",
            json!(4),
            &json!({"args": {"provider": "codex", "profile": "missing"}}),
        );
        assert_eq!(missing["error"]["code"], "malformed_line");
    }

    #[test]
    fn git_commit_creates_a_commit_and_records_audit() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.name", "Baton Tester"]);
        git(&repo, &["config", "user.email", "tester@baton.test"]);
        std::fs::write(repo.join("README.md"), "initial\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        std::fs::write(repo.join("note.txt"), "hello\n").unwrap();
        let store = BatonStore::memory().unwrap();
        let grant = GrantSummary {
            grant_id: "grant-git".to_string(),
            label: Some("test".to_string()),
            scopes: vec!["read".to_string(), "operate".to_string()],
            permission_ceiling: crate::types::PermissionMode::Default.as_str().to_string(),
            project_allowlist: Vec::new(),
            issued_at: "2026-12-25T00:00:00Z".to_string(),
            expires_at: "2026-12-26T00:00:00Z".to_string(),
            revoked_at: None,
        };
        let committed = git_commit(
            &store,
            None,
            &grant,
            json!(1),
            &json!({"args": {"cwd": repo, "message": "add note", "mode": "all"}}),
        );
        assert_eq!(committed["ok"], true, "{committed}");
        assert_eq!(committed["result"]["files"], 1);
        assert_eq!(committed["result"]["message"], "add note");
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "git.commit"));

        let nothing = git_commit(
            &store,
            None,
            &grant,
            json!(2),
            &json!({"args": {"cwd": repo, "message": "empty", "mode": "all"}}),
        );
        assert_eq!(nothing["error"]["code"], "git_error");

        let checks = git_checks(&store, &grant, json!(3), &json!({"args": {"cwd": repo}}));
        assert_eq!(checks["ok"], true, "{checks}");
        assert!(checks["result"]["error"].is_string());
    }
}
