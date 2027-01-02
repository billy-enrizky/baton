//! Mutating commands used by the browser surface.

use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::audit::{self, AuditAction};
use crate::config::{self, ApiSource, AuthMode};
use crate::env_file;
use crate::keychain::{self, Keychain};
use crate::models;
use crate::serve::EnginePool;
use crate::store::{BatonStore, GrantSummary, NewThread, ThreadRow};
use crate::types::{ProviderId, ProviderKey};

fn args(value: &Value) -> Result<&serde_json::Map<String, Value>, Value> {
    value.get("args").and_then(Value::as_object).ok_or_else(|| {
        crate::serve::error_response(Value::Null, "malformed_line", "args must be an object")
    })
}

pub fn thread_json(thread: &ThreadRow) -> Value {
    let project_root = thread.project_root.clone().unwrap_or_else(|| {
        crate::worktree::project_identity_root(std::path::Path::new(&thread.cwd))
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|| thread.cwd.clone())
    });
    json!({
        "id": thread.id,
        "title": thread.title,
        "cwd": thread.cwd,
        "project_root": project_root,
        "provider": thread.provider_key.as_str(),
        "model": thread.current_model,
        "effort": thread.reasoning_effort,
        "permission_mode": thread.permission_mode.as_str(),
        "goal": thread.goal,
        "goal_paused": thread.goal_paused,
        "goal_status": thread.goal_status.as_str(),
        "goal_started_at": thread.goal_started_at,
        "goal_paused_at": thread.goal_paused_at,
        "goal_checks": thread.goal_checks,
        "goal_last_check": thread.goal_last_check,
        "running_turns": 0,
    })
}

pub(crate) fn requested_effort(
    provider_key: &ProviderKey,
    raw: Option<&str>,
    scope: &str,
) -> Result<Option<String>, String> {
    match raw {
        Some(effort) if crate::types::is_effort_clear(effort) => Ok(None),
        Some(effort) if crate::types::effort_values(provider_key).contains(&effort) => {
            Ok(Some(effort.to_string()))
        }
        Some(_) => Err(format!(
            "{scope} args.effort is not offered by this harness"
        )),
        None => Ok(None),
    }
}

const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_PROBE_MAX_BYTES: usize = 1024 * 1024;
const AUTH_PROBE_MAX_MODELS: usize = 200;

#[derive(Debug)]
enum AuthRpcError {
    Invalid(String),
    Internal(String),
}

impl AuthRpcError {
    fn into_response(self, id: Value) -> Value {
        match self {
            Self::Invalid(message) => crate::serve::error_response(id, "malformed_line", message),
            Self::Internal(message) => crate::serve::error_response(id, "internal", message),
        }
    }
}

#[derive(Debug, Clone)]
struct SaveAuthInput {
    provider: ProviderId,
    profile: String,
    source: ApiSource,
    key: Option<String>,
    endpoint: Option<String>,
    region: Option<String>,
    aws_profile: Option<String>,
    project_id: Option<String>,
    credentials_file: Option<String>,
    model: Option<String>,
    activate: bool,
    keep_existing_key: bool,
}

#[derive(Debug)]
struct SavedAuth {
    provider: ProviderId,
    profile: String,
    source: ApiSource,
    storage: String,
    activated: bool,
    description: String,
}

#[derive(Debug, Clone)]
struct AuthProbeTarget {
    provider: ProviderId,
    source: ApiSource,
    key: Option<String>,
    endpoint: Option<String>,
    region: Option<String>,
    aws_profile: Option<String>,
    project_id: Option<String>,
    credentials_file: Option<String>,
}

#[derive(Debug, Clone)]
struct AuthProbeOutcome {
    ok: bool,
    status_code: Option<u16>,
    message: String,
    hint: String,
    models: Vec<String>,
}

impl AuthProbeOutcome {
    fn failure(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            ok: false,
            status_code: None,
            message: message.into(),
            hint: hint.into(),
            models: Vec::new(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "ok": self.ok,
            "status_code": self.status_code,
            "message": self.message,
            "hint": self.hint,
            "models": self.models,
        })
    }
}

fn command_args<'a>(
    id: &Value,
    value: &'a Value,
) -> Result<&'a serde_json::Map<String, Value>, Value> {
    match value.get("args").and_then(Value::as_object) {
        Some(args) => Ok(args),
        None => {
            let mut error = crate::serve::error_response(
                Value::Null,
                "malformed_line",
                "args must be an object",
            );
            error["id"] = id.clone();
            Err(error)
        }
    }
}

fn required_provider(
    args: &serde_json::Map<String, Value>,
    command: &str,
) -> Result<ProviderId, AuthRpcError> {
    args.get("provider")
        .and_then(Value::as_str)
        .and_then(ProviderId::parse)
        .ok_or_else(|| {
            AuthRpcError::Invalid(format!(
                "{command} args.provider must be a built-in harness"
            ))
        })
}

fn optional_bool(
    args: &serde_json::Map<String, Value>,
    name: &str,
    default: bool,
) -> Result<bool, AuthRpcError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(AuthRpcError::Invalid(format!(
            "args.{name} must be true or false"
        ))),
    }
}

fn optional_string(
    args: &serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<String>, AuthRpcError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.trim().to_string())),
        Some(_) => Err(AuthRpcError::Invalid(format!(
            "args.{name} must be a string"
        ))),
    }
}

fn normalized_profile(args: &serde_json::Map<String, Value>) -> Result<String, AuthRpcError> {
    let profile = args
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("default");
    if profile == "default" || config::is_safe_profile_name(profile) {
        Ok(profile.to_string())
    } else {
        Err(AuthRpcError::Invalid(
            "profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit"
                .to_string(),
        ))
    }
}

fn normalized_parameter(
    name: &str,
    value: Option<String>,
    max: usize,
) -> Result<Option<String>, AuthRpcError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > max {
        return Err(AuthRpcError::Invalid(format!(
            "{name} is longer than {max} characters"
        )));
    }
    if value
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(AuthRpcError::Invalid(format!(
            "{name} must not contain spaces or control characters"
        )));
    }
    Ok(Some(value))
}

fn normalize_credentials_file(value: Option<String>) -> Result<Option<String>, AuthRpcError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = if let Some(rest) = value.strip_prefix("~/") {
        crate::paths::user_home().join(rest)
    } else {
        PathBuf::from(&value)
    };
    if !path.is_absolute() {
        return Err(AuthRpcError::Invalid(
            "the credentials file must use a full path or start with ~/".to_string(),
        ));
    }
    let metadata = std::fs::symlink_metadata(&path)
        .map_err(|_| AuthRpcError::Invalid("the credentials file was not found".to_string()))?;
    if metadata.file_type().is_symlink() {
        return Err(AuthRpcError::Invalid(
            "the credentials file must be a real file, not a link".to_string(),
        ));
    }
    if !metadata.is_file() {
        return Err(AuthRpcError::Invalid(
            "the credentials file must be a regular file".to_string(),
        ));
    }
    Ok(Some(path.to_string_lossy().to_string()))
}

fn normalize_model_slug(value: Option<String>) -> Result<Option<String>, AuthRpcError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > 256 || value.chars().any(char::is_control) {
        return Err(AuthRpcError::Invalid(
            "the default model name is not usable".to_string(),
        ));
    }
    Ok(Some(value))
}

fn parse_source_required(args: &serde_json::Map<String, Value>) -> Result<ApiSource, AuthRpcError> {
    let raw = args
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| AuthRpcError::Invalid("auth-save args.source is required".to_string()))?;
    ApiSource::parse(raw)
        .ok_or_else(|| AuthRpcError::Invalid("auth-save args.source is not recognized".to_string()))
}

fn parse_save_auth_input(
    args: &serde_json::Map<String, Value>,
) -> Result<SaveAuthInput, AuthRpcError> {
    let provider = required_provider(args, "auth-save")?;
    let profile = normalized_profile(args)?;
    let source = parse_source_required(args)?;
    if let Err(reason) = config::api_source_available(provider, source) {
        return Err(AuthRpcError::Invalid(reason.to_string()));
    }
    let key = match optional_string(args, "key")? {
        Some(value) => config::normalize_inline_api_key(&value)
            .map_err(|error| AuthRpcError::Invalid(error.to_string()))?,
        None => None,
    };
    let endpoint = match optional_string(args, "endpoint")? {
        Some(value) if !value.is_empty() => config::normalize_custom_endpoint(&value)
            .map_err(|error| AuthRpcError::Invalid(error.to_string()))?,
        _ => None,
    };
    let region = normalized_parameter("region", optional_string(args, "region")?, 64)?;
    let aws_profile = normalized_parameter(
        "the AWS profile",
        optional_string(args, "aws_profile")?,
        128,
    )?;
    let project_id = normalized_parameter(
        "the Google Cloud project",
        optional_string(args, "project_id")?,
        128,
    )?;
    let credentials_file = normalize_credentials_file(optional_string(args, "credentials_file")?)?;
    let model = normalize_model_slug(optional_string(args, "model")?)?;
    let activate = optional_bool(args, "activate", true)?;
    let keep_existing_key = optional_bool(args, "keep_existing_key", false)?;
    let input = SaveAuthInput {
        provider,
        profile,
        source,
        key,
        endpoint,
        region,
        aws_profile,
        project_id,
        credentials_file,
        model,
        activate,
        keep_existing_key,
    };
    validate_save_input(&input)?;
    Ok(input)
}

fn validate_save_input(input: &SaveAuthInput) -> Result<(), AuthRpcError> {
    match input.source {
        ApiSource::Direct => {
            if input.key.is_none() && !input.keep_existing_key {
                return Err(AuthRpcError::Invalid(
                    "Enter an API key to connect this harness.".to_string(),
                ));
            }
        }
        ApiSource::Bedrock => {
            if input.region.is_none() {
                return Err(AuthRpcError::Invalid(
                    "Choose an AWS region for Amazon Bedrock.".to_string(),
                ));
            }
        }
        ApiSource::Vertex => {
            if input.project_id.is_none() {
                return Err(AuthRpcError::Invalid(
                    "Enter the Google Cloud project for Vertex AI.".to_string(),
                ));
            }
            if input.region.is_none() {
                return Err(AuthRpcError::Invalid(
                    "Choose a region for Vertex AI.".to_string(),
                ));
            }
        }
        ApiSource::Vercel | ApiSource::Azure | ApiSource::ThirdParty => {
            if input.key.is_none() && !input.keep_existing_key {
                return Err(AuthRpcError::Invalid(
                    "Enter an API key for this endpoint.".to_string(),
                ));
            }
            if input.endpoint.is_none()
                && config::api_source_default_endpoint(input.provider, input.source).is_empty()
            {
                return Err(AuthRpcError::Invalid("Enter the endpoint URL.".to_string()));
            }
        }
    }
    Ok(())
}

fn secret_env_name(provider: ProviderId, profile: &str) -> String {
    if profile == "default" {
        return models::native_api_key_env(provider).to_string();
    }
    let provider_tag = provider.as_str().to_ascii_uppercase();
    let profile_tag: String = profile
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("BATON_KEY_{provider_tag}_{profile_tag}")
}

fn env_value_nonempty(name: &str) -> bool {
    std::env::var(name)
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

fn aws_ambient_credentials() -> bool {
    [
        "AWS_ACCESS_KEY_ID",
        "AWS_SESSION_TOKEN",
        "AWS_WEB_IDENTITY_TOKEN_FILE",
    ]
    .iter()
    .any(|name| env_value_nonempty(name))
}

fn google_application_credentials_env() -> Option<PathBuf> {
    std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

fn rollback_env_key(path: &Path, key: &str, previous: Option<&str>) {
    match previous {
        Some(value) => {
            let _ = env_file::write_key(path, key, value);
        }
        None => {
            let _ = env_file::remove_key(path, key);
        }
    }
}

fn save_auth_input(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    input: SaveAuthInput,
    keychain: Option<&Keychain>,
) -> Result<SavedAuth, AuthRpcError> {
    let mut transaction = config::ConfigTransaction::begin(home, true)
        .map_err(|error| AuthRpcError::Internal(error.to_string()))?;
    let existing_entry =
        config::scoped_auth_entry(transaction.file(), input.provider, &input.profile).cloned();
    let old_account = existing_entry
        .as_ref()
        .and_then(|entry| entry.api_key_keychain.clone());
    let existing_inline_key = if input.key.is_none() && input.keep_existing_key {
        existing_entry
            .as_ref()
            .filter(|entry| entry.api_key_keychain.is_none())
            .and_then(|entry| entry.api_key.clone())
            .filter(|key| !key.trim().is_empty())
    } else {
        None
    };
    let secret_to_store = input.key.clone().or(existing_inline_key);
    let configured_env_file = transaction.file().env_file.clone();
    let env_file_setting = configured_env_file
        .clone()
        .unwrap_or_else(|| env_file::DEFAULT_ENV_FILE.to_string());
    let env_name = secret_env_name(input.provider, &input.profile);

    let mut env_file_path: Option<PathBuf> = None;
    let mut new_account: Option<String> = None;
    let mut stored_in_env = false;
    let mut env_previous: Option<String> = None;
    let mut storage = "ambient-chain".to_string();

    if let Some(key) = secret_to_store.as_deref() {
        let strict = keychain
            .map(|keychain| keychain::store_api_key_strict(Some(keychain), input.provider, key))
            .unwrap_or_else(|| Err("no system keychain available".into()));
        match strict {
            Ok(account) => {
                new_account = Some(account);
                storage = "keychain".to_string();
            }
            Err(_) => {
                let path = env_file::expand(home, &env_file_setting)
                    .map_err(|error| AuthRpcError::Internal(error.to_string()))?;
                env_previous = env_file::read_key(&path, &env_name)
                    .map_err(|error| AuthRpcError::Internal(error.to_string()))?;
                env_file::write_key(&path, &env_name, key)
                    .map_err(|error| AuthRpcError::Internal(error.to_string()))?;
                env_file_path = Some(path);
                stored_in_env = true;
                storage = "env-file".to_string();
            }
        }
    }

    let activated = (|| -> Result<bool, AuthRpcError> {
        let file = transaction.file_mut();
        if input.profile != "default" {
            file.profiles
                .entry(input.provider.as_str().to_string())
                .or_default()
                .entry(input.profile.clone())
                .or_default();
        }
        let entry = config::scoped_auth_entry_mut(file, input.provider, &input.profile)
            .ok_or_else(|| {
                AuthRpcError::Internal("the profile could not be created".to_string())
            })?;
        entry.api_base_url = None;
        for name in config::recipe_env_names(input.provider) {
            entry.api_env.remove(name);
        }
        entry.mode = Some(AuthMode::Api);
        entry.api_source = Some(input.source.as_str().to_string());
        if secret_to_store.is_some() {
            entry.api_key = None;
            entry.api_key_keychain = new_account.clone();
            entry.api_key_env = if stored_in_env {
                Some(env_name.clone())
            } else {
                None
            };
        } else if !input.keep_existing_key {
            entry.api_key = None;
            entry.api_key_keychain = None;
            entry.api_key_env = None;
        }
        match input.source {
            ApiSource::Direct => {}
            ApiSource::Bedrock => {
                let region = input.region.clone().ok_or_else(|| {
                    AuthRpcError::Invalid("Choose an AWS region for Amazon Bedrock.".to_string())
                })?;
                entry
                    .api_env
                    .insert("CLAUDE_CODE_USE_BEDROCK".to_string(), "1".to_string());
                entry.api_env.insert("AWS_REGION".to_string(), region);
                if let Some(aws_profile) = input.aws_profile.clone() {
                    entry.api_env.insert("AWS_PROFILE".to_string(), aws_profile);
                }
            }
            ApiSource::Vertex => {
                let region = input.region.clone().ok_or_else(|| {
                    AuthRpcError::Invalid("Choose a region for Vertex AI.".to_string())
                })?;
                let project = input.project_id.clone().ok_or_else(|| {
                    AuthRpcError::Invalid(
                        "Enter the Google Cloud project for Vertex AI.".to_string(),
                    )
                })?;
                match input.provider {
                    ProviderId::Claude => {
                        entry
                            .api_env
                            .insert("CLAUDE_CODE_USE_VERTEX".to_string(), "1".to_string());
                        entry
                            .api_env
                            .insert("ANTHROPIC_VERTEX_PROJECT_ID".to_string(), project);
                        entry.api_env.insert("CLOUD_ML_REGION".to_string(), region);
                    }
                    ProviderId::Antigravity => {
                        entry
                            .api_env
                            .insert("GOOGLE_GENAI_USE_VERTEXAI".to_string(), "1".to_string());
                        entry
                            .api_env
                            .insert("GOOGLE_CLOUD_PROJECT".to_string(), project);
                        entry
                            .api_env
                            .insert("GOOGLE_CLOUD_LOCATION".to_string(), region);
                    }
                    _ => {
                        return Err(AuthRpcError::Invalid(
                            "Vertex AI needs Claude Code or Antigravity".to_string(),
                        ))
                    }
                }
                if let Some(credentials_file) = input.credentials_file.clone() {
                    entry.api_env.insert(
                        "GOOGLE_APPLICATION_CREDENTIALS".to_string(),
                        credentials_file,
                    );
                }
            }
            ApiSource::Vercel | ApiSource::Azure | ApiSource::ThirdParty => {
                let endpoint = input.endpoint.clone().or_else(|| {
                    let default = config::api_source_default_endpoint(input.provider, input.source);
                    (!default.is_empty()).then(|| default.to_string())
                });
                let endpoint = endpoint
                    .ok_or_else(|| AuthRpcError::Invalid("Enter the endpoint URL.".to_string()))?;
                if let Some(env_name) = config::api_endpoint_env(input.provider) {
                    entry.api_env.insert(env_name.to_string(), endpoint.clone());
                } else {
                    entry.api_base_url = Some(endpoint.clone());
                }
                if input.source == ApiSource::Azure {
                    entry
                        .api_env
                        .insert("AZURE_OPENAI_ENDPOINT".to_string(), endpoint);
                }
            }
        }
        if stored_in_env && configured_env_file.is_none() {
            file.env_file = Some(env_file::DEFAULT_ENV_FILE.to_string());
        }
        if let Some(model) = input.model.clone() {
            let key = if input.profile == "default" {
                input.provider.as_str().to_string()
            } else {
                format!("{}/{}", input.provider.as_str(), input.profile)
            };
            file.default_models
                .get_or_insert_with(BTreeMap::new)
                .insert(key, model);
        }
        if input.activate {
            if input.profile == "default" {
                config::set_active_profile(file, input.provider, None)
                    .map_err(|error| AuthRpcError::Invalid(error.to_string()))?;
            } else {
                config::set_active_profile(file, input.provider, Some(&input.profile))
                    .map_err(|error| AuthRpcError::Invalid(error.to_string()))?;
            }
        }
        Ok(input.activate)
    })();

    let activated = match activated {
        Ok(activated) => activated,
        Err(error) => {
            if let Some(account) = new_account.as_deref() {
                let _ = keychain::delete_account(keychain, account);
            }
            if let Some(path) = env_file_path.as_deref() {
                rollback_env_key(path, &env_name, env_previous.as_deref());
            }
            return Err(error);
        }
    };
    if let Err(error) = transaction.commit() {
        if let Some(account) = new_account.as_deref() {
            let _ = keychain::delete_account(keychain, account);
        }
        if let Some(path) = env_file_path.as_deref() {
            rollback_env_key(path, &env_name, env_previous.as_deref());
        }
        return Err(AuthRpcError::Internal(error.to_string()));
    }
    if let Some(old) = old_account.as_deref() {
        if new_account.as_deref() != Some(old)
            && (secret_to_store.is_some() || !input.keep_existing_key)
        {
            let _ = keychain::delete_account(keychain, old);
        }
    }
    if secret_to_store.is_none() {
        storage = if input.keep_existing_key
            && existing_entry
                .as_ref()
                .and_then(|entry| entry.api_key_keychain.as_ref())
                .is_some()
        {
            "keychain".to_string()
        } else if input.keep_existing_key
            && existing_entry
                .as_ref()
                .and_then(|entry| entry.api_key_env.as_deref())
                .is_some_and(|name| {
                    env_file::expand(home, &env_file_setting)
                        .ok()
                        .and_then(|path| env_file::read_key(&path, name).ok().flatten())
                        .is_some()
                })
        {
            "env-file".to_string()
        } else {
            "ambient-chain".to_string()
        };
    }
    let pin = if input.profile == "default" {
        Some("")
    } else {
        Some(input.profile.as_str())
    };
    let resolved =
        config::resolve_provider_config_pinned(input.provider, home, home, None, None, None, pin);
    let description = config::describe_auth_with_profile(&resolved);
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        grant_id,
        &environment,
        Some(input.provider.as_str()),
        None,
        AuditAction::SettingsWrite,
        &json!({
            "provider": input.provider.as_str(),
            "profile": input.profile,
            "source": input.source.as_str(),
            "storage": storage,
        }),
    ) {
        let _ = store.append_audit_event(&event);
    }
    Ok(SavedAuth {
        provider: input.provider,
        profile: input.profile,
        source: input.source,
        storage,
        activated,
        description,
    })
}

fn auth_save_with_keychain(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
    keychain: Option<&Keychain>,
) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let input = match parse_save_auth_input(args) {
        Ok(input) => input,
        Err(error) => return error.into_response(id),
    };
    match save_auth_input(home, store, engine, grant_id, input, keychain) {
        Ok(saved) => crate::serve::response(
            id,
            json!({
                "provider": saved.provider.as_str(),
                "profile": saved.profile,
                "mode": "api",
                "source": saved.source.as_str(),
                "storage": saved.storage,
                "activated": saved.activated,
                "description": saved.description,
            }),
        ),
        Err(error) => error.into_response(id),
    }
}

pub fn auth_save(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    let keychain = crate::keychain::Keychain::system();
    auth_save_with_keychain(home, store, engine, grant_id, id, value, keychain.as_ref())
}

fn set_api_key_with_keychain(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
    keychain: Option<&Keychain>,
) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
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
    let active_profile = config::load_config_file(home)
        .and_then(|file| config::active_profile_name(&file, provider))
        .unwrap_or_else(|| "default".to_string());
    let input = SaveAuthInput {
        provider,
        profile: active_profile,
        source: ApiSource::Direct,
        key: Some(key),
        endpoint: None,
        region: None,
        aws_profile: None,
        project_id: None,
        credentials_file: None,
        model: None,
        activate: false,
        keep_existing_key: false,
    };
    match save_auth_input(home, store, engine, grant_id, input, keychain) {
        Ok(saved) => crate::serve::response(
            id,
            json!({
                "provider": saved.provider.as_str(),
                "mode": "api",
                "profile": saved.profile,
                "storage": saved.storage,
            }),
        ),
        Err(error) => error.into_response(id),
    }
}

fn source_auth_fields(source: ApiSource) -> Vec<&'static str> {
    match source {
        ApiSource::Direct => vec!["key"],
        ApiSource::Bedrock => vec!["region", "aws_profile"],
        ApiSource::Vertex => vec!["project_id", "region", "credentials_file"],
        ApiSource::Vercel => vec!["key", "endpoint"],
        ApiSource::Azure | ApiSource::ThirdParty => vec!["key", "endpoint", "model"],
    }
}

fn aws_default_region() -> Option<String> {
    ["AWS_REGION", "AWS_DEFAULT_REGION"]
        .iter()
        .find_map(|name| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

pub fn auth_options(home: &Path) -> Value {
    let sources: Vec<Value> = config::API_SOURCES
        .iter()
        .map(|source| {
            let providers: Vec<&str> = ProviderId::all()
                .iter()
                .filter(|provider| config::api_source_available(**provider, *source).is_ok())
                .map(|provider| provider.as_str())
                .collect();
            let default_endpoints: serde_json::Map<String, Value> = ProviderId::all()
                .iter()
                .filter_map(|provider| {
                    let endpoint = config::api_source_default_endpoint(*provider, *source);
                    (!endpoint.is_empty()).then(|| {
                        (
                            provider.as_str().to_string(),
                            Value::String(endpoint.to_string()),
                        )
                    })
                })
                .collect();
            json!({
                "id": source.as_str(),
                "label": source.label(),
                "providers": providers,
                "fields": source_auth_fields(*source),
                "default_endpoints": default_endpoints,
            })
        })
        .collect();
    let (gcp_project, gcp_adc_present) = config::detect_gcloud_defaults();
    let env_file_setting = config::load_config_file(home)
        .and_then(|file| file.env_file)
        .unwrap_or_else(|| env_file::DEFAULT_ENV_FILE.to_string());
    let env_file_path = env_file::expand(home, &env_file_setting)
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or(env_file_setting);
    json!({
        "sources": sources,
        "aws_profiles": config::detect_aws_profiles(),
        "aws_default_region": aws_default_region(),
        "gcp_project": gcp_project,
        "gcp_adc_present": gcp_adc_present,
        "keychain_available": crate::keychain::Keychain::system().is_some(),
        "env_file_path": env_file_path,
    })
}

fn saved_endpoint(provider: ProviderId, auth: &config::EffectiveProviderConfig) -> Option<String> {
    auth.api_base_url
        .clone()
        .or_else(|| {
            config::api_endpoint_env(provider).and_then(|name| auth.api_env.get(name).cloned())
        })
        .or_else(|| {
            (provider == ProviderId::Codex)
                .then(|| auth.api_env.get("AZURE_OPENAI_ENDPOINT").cloned())
                .flatten()
        })
}

fn resolve_auth_probe_target(
    home: &Path,
    args: &serde_json::Map<String, Value>,
) -> Result<AuthProbeTarget, AuthRpcError> {
    let provider = required_provider(args, "auth-test")?;
    let profile = match args
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(name) if name == "default" || config::is_safe_profile_name(name) => {
            Some(name.to_string())
        }
        Some(_) => {
            return Err(AuthRpcError::Invalid(
                "profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit"
                    .to_string(),
            ))
        }
        None => None,
    };
    let use_saved_key = optional_bool(args, "use_saved_key", false)?;
    let draft_source = match optional_string(args, "source")? {
        Some(value) if !value.is_empty() => {
            Some(ApiSource::parse(&value).ok_or_else(|| {
                AuthRpcError::Invalid("args.source is not recognized".to_string())
            })?)
        }
        _ => None,
    };
    let draft_key = match optional_string(args, "key")? {
        Some(value) if !value.is_empty() => config::normalize_inline_api_key(&value)
            .map_err(|error| AuthRpcError::Invalid(error.to_string()))?,
        _ => None,
    };
    let draft_endpoint = match optional_string(args, "endpoint")? {
        Some(value) if !value.is_empty() => config::normalize_custom_endpoint(&value)
            .map_err(|error| AuthRpcError::Invalid(error.to_string()))?,
        _ => None,
    };
    let draft_region = normalized_parameter("region", optional_string(args, "region")?, 64)?;
    let draft_aws_profile = normalized_parameter(
        "the AWS profile",
        optional_string(args, "aws_profile")?,
        128,
    )?;
    let draft_project_id = normalized_parameter(
        "the Google Cloud project",
        optional_string(args, "project_id")?,
        128,
    )?;
    let draft_credentials_file =
        normalize_credentials_file(optional_string(args, "credentials_file")?)?;

    let use_saved = use_saved_key || (draft_source.is_none() && draft_key.is_none());
    let (
        mut source,
        mut key,
        mut endpoint,
        mut region,
        mut aws_profile,
        mut project_id,
        mut credentials_file,
    ) = (ApiSource::Direct, None, None, None, None, None, None);

    if use_saved {
        let pin = match profile.as_deref() {
            Some("default") => Some(""),
            Some(name) => Some(name),
            None => None,
        };
        let resolved =
            config::resolve_provider_config_pinned(provider, home, home, None, None, None, pin);
        source = resolved.api_source.unwrap_or(ApiSource::Direct);
        key = resolved.api_key.clone();
        endpoint = saved_endpoint(provider, &resolved);
        region = resolved
            .api_env
            .get("AWS_REGION")
            .or_else(|| resolved.api_env.get("CLOUD_ML_REGION"))
            .or_else(|| resolved.api_env.get("GOOGLE_CLOUD_LOCATION"))
            .cloned();
        aws_profile = resolved.api_env.get("AWS_PROFILE").cloned();
        project_id = resolved
            .api_env
            .get("ANTHROPIC_VERTEX_PROJECT_ID")
            .or_else(|| resolved.api_env.get("GOOGLE_CLOUD_PROJECT"))
            .cloned();
        credentials_file = resolved
            .api_env
            .get("GOOGLE_APPLICATION_CREDENTIALS")
            .cloned();
    }

    if let Some(draft_source) = draft_source {
        source = draft_source;
    }
    if let Some(draft_key) = draft_key {
        key = Some(draft_key);
    }
    if let Some(draft_endpoint) = draft_endpoint {
        endpoint = Some(draft_endpoint);
    }
    if let Some(draft_region) = draft_region {
        region = Some(draft_region);
    }
    if let Some(draft_aws_profile) = draft_aws_profile {
        aws_profile = Some(draft_aws_profile);
    }
    if let Some(draft_project_id) = draft_project_id {
        project_id = Some(draft_project_id);
    }
    if let Some(draft_credentials_file) = draft_credentials_file {
        credentials_file = Some(draft_credentials_file);
    }
    if let Some(credentials_file) = credentials_file.as_deref() {
        if !Path::new(credentials_file).is_file() {
            return Err(AuthRpcError::Invalid(
                "the credentials file was not found".to_string(),
            ));
        }
    }
    Ok(AuthProbeTarget {
        provider,
        source,
        key,
        endpoint,
        region,
        aws_profile,
        project_id,
        credentials_file,
    })
}

fn redact_probe_text(text: &str, secret: Option<&str>) -> String {
    let mut cleaned = text.to_string();
    if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
        cleaned = cleaned.replace(secret, "[redacted]");
    }
    let cleaned: String = cleaned
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > 180 {
        let mut shortened: String = trimmed.chars().take(177).collect();
        shortened.push_str("...");
        shortened
    } else {
        trimmed.to_string()
    }
}

fn probe_error_summary(body: &str, secret: Option<&str>) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(message) = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .or_else(|| value.get("message").and_then(Value::as_str))
            .or_else(|| value.pointer("/error").and_then(Value::as_str))
        {
            return redact_probe_text(message, secret);
        }
    }
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    redact_probe_text(line, secret)
}

fn http_status_failure(code: u16, body: &str, secret: Option<&str>) -> (String, String) {
    match code {
        401 | 403 => (
            "The API key was rejected.".to_string(),
            "Check that the key is active and has access to this API.".to_string(),
        ),
        404 => (
            "The endpoint returned 404.".to_string(),
            "Check the Base URL path. Many gateways need a /v1 suffix.".to_string(),
        ),
        429 => (
            "The provider is rate limiting requests.".to_string(),
            "Wait a moment and try again.".to_string(),
        ),
        300..=399 => (
            "The endpoint tried to redirect the request.".to_string(),
            "Use the final URL instead of a redirecting address.".to_string(),
        ),
        500..=599 => (
            "The provider had a server error.".to_string(),
            "Try again in a moment.".to_string(),
        ),
        _ => {
            let summary = probe_error_summary(body, secret);
            if summary.is_empty() {
                (
                    format!("The provider returned status {code}."),
                    "Check the endpoint and API key.".to_string(),
                )
            } else {
                (
                    format!("The provider refused the request ({code}): {summary}"),
                    "Check the endpoint and API key.".to_string(),
                )
            }
        }
    }
}

fn extract_model_ids(body: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |raw: &str| {
        let raw = raw.trim();
        if raw.is_empty()
            || raw.len() > 256
            || raw.chars().any(char::is_control)
            || models.len() >= AUTH_PROBE_MAX_MODELS
            || !seen.insert(raw.to_string())
        {
            return;
        }
        models.push(raw.to_string());
    };
    let mut from_array = |items: &[Value]| {
        for item in items {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                push(id);
            } else if let Some(name) = item.get("name").and_then(Value::as_str) {
                push(name);
            } else if let Some(id) = item.as_str() {
                push(id);
            }
        }
    };
    if let Some(items) = value.get("data").and_then(Value::as_array) {
        from_array(items);
    }
    if let Some(items) = value.get("models").and_then(Value::as_array) {
        from_array(items);
    }
    if let Some(items) = value.as_array() {
        from_array(items);
    }
    models
}

fn auth_probe_headers(target: &AuthProbeTarget, key: &str) -> Vec<(&'static str, String)> {
    let bearer = || ("Authorization", format!("Bearer {key}"));
    match target.source {
        ApiSource::Azure => vec![("api-key", key.to_string())],
        ApiSource::Vercel => vec![bearer()],
        ApiSource::ThirdParty => match target.provider {
            ProviderId::Claude => vec![
                ("x-api-key", key.to_string()),
                ("anthropic-version", "2023-06-01".to_string()),
            ],
            ProviderId::Antigravity => vec![("x-goog-api-key", key.to_string())],
            _ => vec![bearer()],
        },
        ApiSource::Direct => match target.provider {
            ProviderId::Claude => vec![
                ("x-api-key", key.to_string()),
                ("anthropic-version", "2023-06-01".to_string()),
            ],
            ProviderId::Antigravity => vec![("x-goog-api-key", key.to_string())],
            _ => vec![bearer()],
        },
        ApiSource::Bedrock | ApiSource::Vertex => Vec::new(),
    }
}

fn direct_models_url(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Claude => "https://api.anthropic.com/v1/models",
        ProviderId::Codex => "https://api.openai.com/v1/models",
        ProviderId::Antigravity => "https://generativelanguage.googleapis.com/v1beta/models",
        ProviderId::Grok => "https://api.x.ai/v1/models",
        ProviderId::Cursor | ProviderId::OpenCode => "",
    }
}

fn endpoint_models_url(endpoint: &str) -> Result<String, String> {
    let normalized = config::normalize_custom_endpoint(endpoint)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Enter the endpoint URL.".to_string())?;
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.ends_with("/models") {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("{trimmed}/models"))
    }
}

fn fetch_models_over_http(
    url: &str,
    headers: &[(&'static str, String)],
    secret: Option<&str>,
) -> AuthProbeOutcome {
    let url = url.to_string();
    let headers = headers.to_vec();
    let secret = secret.map(str::to_string);
    std::thread::spawn(move || fetch_models_over_http_on_thread(&url, &headers, secret.as_deref()))
        .join()
        .unwrap_or_else(|_| {
            AuthProbeOutcome::failure("The connection test stopped unexpectedly.", "Try again.")
        })
}

fn fetch_models_over_http_on_thread(
    url: &str,
    headers: &[(&'static str, String)],
    secret: Option<&str>,
) -> AuthProbeOutcome {
    let client = match reqwest::blocking::Client::builder()
        .timeout(AUTH_PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Baton")
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            let _ = error;
            return AuthProbeOutcome::failure("Could not start the connection test.", "Try again.");
        }
    };
    let mut request = client.get(url);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = match request.send() {
        Ok(response) => response,
        Err(error) if error.is_timeout() => {
            return AuthProbeOutcome::failure(
                "The request timed out.",
                "Check that the server is reachable and try again.",
            )
        }
        Err(_) => {
            return AuthProbeOutcome::failure(
                "Could not reach the endpoint.",
                "Check the URL and your network connection.",
            )
        }
    };
    let status = response.status();
    let code = status.as_u16();
    let mut body = Vec::new();
    if response
        .take((AUTH_PROBE_MAX_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .is_err()
    {
        return AuthProbeOutcome::failure("The response could not be read.", "Try again.");
    }
    if body.len() > AUTH_PROBE_MAX_BYTES {
        return AuthProbeOutcome {
            ok: false,
            status_code: Some(code),
            message: "The response was larger than 1 MB.".to_string(),
            hint: "Use an endpoint that returns a normal model list.".to_string(),
            models: Vec::new(),
        };
    }
    let text = String::from_utf8_lossy(&body).to_string();
    if !status.is_success() {
        let (message, hint) = http_status_failure(code, &text, secret);
        return AuthProbeOutcome {
            ok: false,
            status_code: Some(code),
            message,
            hint,
            models: Vec::new(),
        };
    }
    let models = extract_model_ids(&text);
    let hint = if models.is_empty() {
        "The endpoint answered but did not list models.".to_string()
    } else {
        format!("Found {} models.", models.len())
    };
    AuthProbeOutcome {
        ok: true,
        status_code: Some(code),
        message: "Connected successfully.".to_string(),
        hint,
        models,
    }
}

fn probe_bedrock(target: &AuthProbeTarget) -> AuthProbeOutcome {
    let Some(region) = target.region.as_deref().filter(|region| !region.is_empty()) else {
        return AuthProbeOutcome::failure(
            "Choose an AWS region.",
            "Amazon Bedrock requests need a region such as us-east-1.",
        );
    };
    let profiles = config::detect_aws_profiles();
    let ambient = aws_ambient_credentials();
    if let Some(profile) = target.aws_profile.as_deref() {
        if !profiles.iter().any(|known| known == profile)
            && !(ambient && std::env::var("AWS_PROFILE").ok().as_deref() == Some(profile))
        {
            return AuthProbeOutcome::failure(
                format!("The AWS profile {profile} was not found."),
                "Run aws configure list-profiles or choose another profile.",
            );
        }
    } else if profiles.is_empty() && !ambient {
        return AuthProbeOutcome::failure(
            "No AWS credentials were found on this computer.",
            "Run aws configure or set AWS_PROFILE, then try again.",
        );
    }
    AuthProbeOutcome {
        ok: true,
        status_code: None,
        message: format!("AWS credentials are ready for {region}."),
        hint: target
            .aws_profile
            .as_deref()
            .map(|profile| format!("Using profile {profile}."))
            .unwrap_or_default(),
        models: Vec::new(),
    }
}

fn probe_vertex_with_adc(
    target: &AuthProbeTarget,
    adc_present: bool,
    env_credentials_present: bool,
) -> AuthProbeOutcome {
    let Some(project) = target
        .project_id
        .as_deref()
        .filter(|value| !value.is_empty())
    else {
        return AuthProbeOutcome::failure(
            "Enter the Google Cloud project.",
            "Find the project ID in the Google Cloud console.",
        );
    };
    let Some(region) = target.region.as_deref().filter(|value| !value.is_empty()) else {
        return AuthProbeOutcome::failure(
            "Choose a Vertex AI region.",
            "Use the region where your models are enabled.",
        );
    };
    let credentials_file_present = target
        .credentials_file
        .as_deref()
        .map(|path| Path::new(path).is_file())
        .unwrap_or(false)
        || env_credentials_present;
    if !adc_present && !credentials_file_present {
        return AuthProbeOutcome::failure(
            "Google Cloud sign-in was not found.",
            "Run gcloud auth application-default login, or choose a credentials file.",
        );
    }
    AuthProbeOutcome {
        ok: true,
        status_code: None,
        message: format!("Google Cloud project {project} is ready."),
        hint: format!("Region {region}."),
        models: Vec::new(),
    }
}

fn probe_vertex(target: &AuthProbeTarget) -> AuthProbeOutcome {
    probe_vertex_with_adc(
        target,
        config::detect_gcloud_defaults().1,
        google_application_credentials_env().is_some(),
    )
}

fn probe_auth_target(target: &AuthProbeTarget) -> AuthProbeOutcome {
    if let Err(reason) = config::api_source_available(target.provider, target.source) {
        return AuthProbeOutcome::failure(reason, "Choose a compatible harness.");
    }
    match target.source {
        ApiSource::Bedrock => probe_bedrock(target),
        ApiSource::Vertex => probe_vertex(target),
        ApiSource::Direct => {
            if matches!(target.provider, ProviderId::Cursor | ProviderId::OpenCode) {
                let Some(key) = target.key.as_deref().filter(|key| !key.is_empty()) else {
                    return AuthProbeOutcome::failure(
                        "Enter an API key.",
                        "Paste the key from the provider dashboard.",
                    );
                };
                let _ = key;
                return AuthProbeOutcome {
                    ok: true,
                    status_code: None,
                    message: "The key format looks valid.".to_string(),
                    hint: format!(
                        "{} checks the key on the first turn.",
                        if target.provider == ProviderId::Cursor {
                            "Cursor"
                        } else {
                            "OpenCode"
                        }
                    ),
                    models: Vec::new(),
                };
            }
            let Some(key) = target.key.as_deref().filter(|key| !key.is_empty()) else {
                return AuthProbeOutcome::failure(
                    "Enter an API key.",
                    "Paste the key from the provider dashboard.",
                );
            };
            let url = direct_models_url(target.provider);
            if url.is_empty() {
                return AuthProbeOutcome::failure(
                    "This harness does not have a model list.",
                    "The key is checked on the first turn.",
                );
            }
            let headers = auth_probe_headers(target, key);
            fetch_models_over_http(url, &headers, Some(key))
        }
        ApiSource::Vercel | ApiSource::Azure | ApiSource::ThirdParty => {
            let Some(key) = target.key.as_deref().filter(|key| !key.is_empty()) else {
                return AuthProbeOutcome::failure(
                    "Enter an API key.",
                    "Paste the key from the gateway dashboard.",
                );
            };
            let endpoint = target.endpoint.as_deref().or_else(|| {
                let default = config::api_source_default_endpoint(target.provider, target.source);
                (!default.is_empty()).then_some(default)
            });
            let Some(endpoint) = endpoint else {
                return AuthProbeOutcome::failure(
                    "Enter the endpoint URL.",
                    "Use the Base URL from the gateway settings.",
                );
            };
            let url = match endpoint_models_url(endpoint) {
                Ok(url) => url,
                Err(message) => {
                    return AuthProbeOutcome::failure(message, "Use an http or https URL.")
                }
            };
            let headers = auth_probe_headers(target, key);
            fetch_models_over_http(&url, &headers, Some(key))
        }
    }
}

pub fn auth_test(home: &Path, id: Value, value: &Value) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    match resolve_auth_probe_target(home, args) {
        Ok(target) => crate::serve::response(id, probe_auth_target(&target).to_json()),
        Err(error) => error.into_response(id),
    }
}

pub fn gateway_models_fetch(home: &Path, id: Value, value: &Value) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    match resolve_auth_probe_target(home, args) {
        Ok(target) => {
            let mut outcome = probe_auth_target(&target);
            if outcome.ok {
                outcome.models.truncate(AUTH_PROBE_MAX_MODELS);
            }
            crate::serve::response(id, outcome.to_json())
        }
        Err(error) => error.into_response(id),
    }
}

/// Runs the shared speech backend for a socket request and returns the
/// response with its audit summary. The audio and the recognized text never
/// enter the audit row.
pub fn speech_transcribe(
    home: &Path,
    id: Value,
    value: &Value,
) -> (Value, crate::speech::SpeechAudit) {
    let started = std::time::Instant::now();
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(response) => {
            return (
                response,
                crate::speech::SpeechAudit {
                    backend: "none".to_string(),
                    bytes: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                },
            )
        }
    };
    let audio = match args.get("audio_base64").and_then(Value::as_str) {
        Some(audio) if !audio.trim().is_empty() => audio,
        _ => {
            return (
                crate::serve::error_response(
                    id,
                    "malformed_line",
                    "args.audio_base64 is required",
                ),
                crate::speech::SpeechAudit {
                    backend: "none".to_string(),
                    bytes: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                },
            )
        }
    };
    let mime = match args.get("mime").and_then(Value::as_str) {
        Some(mime) if !mime.trim().is_empty() => mime,
        _ => {
            return (
                crate::serve::error_response(id, "malformed_line", "args.mime is required"),
                crate::speech::SpeechAudit {
                    backend: "none".to_string(),
                    bytes: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                },
            )
        }
    };
    let language = args
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|language| !language.is_empty());
    let (result, audit) = crate::speech::transcribe(home, audio, mime, language);
    let response = match result {
        Ok(transcription) => crate::serve::response(id, transcription.to_json()),
        Err(error) => {
            let mut response = crate::serve::error_response(id, error.code, error.message);
            if let Some(hint) = error.hint {
                response["error"]["hint"] = json!(hint);
            }
            response
        }
    };
    (response, audit)
}

pub fn set_api_key(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    let keychain = Keychain::system();
    set_api_key_with_keychain(home, store, engine, grant_id, id, value, keychain.as_ref())
}

pub(crate) fn onboarding_backend() -> std::sync::Arc<dyn crate::onboarding::OnboardingBackend> {
    std::sync::Arc::new(crate::onboarding::SystemBackend)
}

fn onboarding_environment(engine: Option<&EnginePool>) -> String {
    engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into())
}

fn job_snapshot_payload(snapshot: &crate::onboarding::JobSnapshot, reused: bool) -> Value {
    let mut payload = crate::onboarding::snapshot_json(snapshot);
    payload["reused"] = json!(reused);
    payload
}

fn required_job_id(
    args: &serde_json::Map<String, Value>,
    command: &str,
) -> Result<String, AuthRpcError> {
    match args.get("job_id").and_then(Value::as_str).map(str::trim) {
        Some(job_id) if !job_id.is_empty() && job_id.len() <= 128 => Ok(job_id.to_string()),
        _ => Err(AuthRpcError::Invalid(format!(
            "{command} args.job_id is required"
        ))),
    }
}

fn lookup_onboarding_job(id: &Value, job_id: &str) -> Result<crate::onboarding::JobHandle, Value> {
    crate::onboarding::with_registry(|registry| registry.get(job_id)).ok_or_else(|| {
        crate::serve::error_response(
            id.clone(),
            "not_found",
            "That setup step is no longer available. Start it again.",
        )
    })
}

fn finalize_onboarding_job(store: &BatonStore, handle: &crate::onboarding::JobHandle) {
    let Some(terminal) = crate::onboarding::begin_finalization(handle) else {
        return;
    };
    let snapshot = &terminal.snapshot;
    let provider = snapshot.provider;
    let mut complete = true;
    match snapshot.kind {
        crate::onboarding::JobKind::Login
            if snapshot.state == crate::onboarding::JobState::Succeeded =>
        {
            let profile = snapshot
                .profile
                .clone()
                .unwrap_or_else(|| "default".to_string());
            let key = crate::profile_cooldown::key(&profile);
            if store.clear_profile_signed_out(provider, key).is_err() {
                complete = false;
            } else {
                match audit::grant_event(
                    &terminal.grant_id,
                    &terminal.environment,
                    Some(provider.as_str()),
                    None,
                    AuditAction::HarnessLogin,
                    &json!({
                        "provider": provider.as_str(),
                        "profile": profile,
                    }),
                ) {
                    Ok(event) if store.append_audit_event(&event).is_ok() => {}
                    _ => complete = false,
                }
            }
        }
        crate::onboarding::JobKind::Install => {
            match audit::grant_event_with_result(
                &terminal.grant_id,
                &terminal.environment,
                Some(provider.as_str()),
                None,
                AuditAction::HarnessInstall,
                &json!({
                    "provider": provider.as_str(),
                    "state": snapshot.state.as_str(),
                    "path": snapshot.path,
                    "version": snapshot.version,
                }),
                snapshot.state.as_str(),
            ) {
                Ok(event) if store.append_audit_event(&event).is_ok() => {}
                _ => complete = false,
            }
        }
        _ => {}
    }
    if complete {
        crate::onboarding::mark_finalized(handle);
    } else {
        crate::onboarding::abort_finalization(handle);
    }
}

pub(crate) fn finalize_onboarding_job_by_id(store: &BatonStore, job_id: &str) {
    let Some(handle) =
        crate::onboarding::with_registry(|registry| registry.get(job_id))
    else {
        return;
    };
    finalize_onboarding_job(store, &handle);
}

fn finalize_terminal_response(store: &BatonStore, response: &Value) {
    if let Some(job_id) = response
        .get("result")
        .and_then(|result| result.get("job_id"))
        .and_then(Value::as_str)
    {
        finalize_onboarding_job_by_id(store, job_id);
    }
}

fn onboarding_start_error(id: Value, error: crate::onboarding::StartJobError) -> Value {
    match error {
        crate::onboarding::StartJobError::NotInstalled(message) => {
            crate::serve::error_response(id, "not_installed", message)
        }
        crate::onboarding::StartJobError::Conflict(message) => {
            crate::serve::error_response(id, "conflict", message)
        }
    }
}

pub fn auth_login(
    home: &Path,
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    auth_login_with_backend(
        home,
        store,
        engine,
        grant_id,
        id,
        value,
        onboarding_backend(),
    )
}

fn auth_login_with_backend(
    home: &Path,
    _store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
    backend: std::sync::Arc<dyn crate::onboarding::OnboardingBackend>,
) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let provider = match required_provider(args, "auth-login") {
        Ok(provider) => provider,
        Err(error) => return error.into_response(id),
    };
    let profile = match normalized_profile(args) {
        Ok(profile) => profile,
        Err(error) => return error.into_response(id),
    };
    let environment = onboarding_environment(engine);
    let created = crate::onboarding::with_registry(|registry| {
        crate::onboarding::create_login_job(
            registry,
            provider,
            &profile,
            grant_id,
            &environment,
            backend.as_ref(),
        )
    });
    let (handle, start) = match created {
        Ok(pair) => pair,
        Err(error) => return onboarding_start_error(id, error),
    };
    if start {
        crate::onboarding::start_login_job(handle.clone(), home.to_path_buf(), backend);
    }
    let snapshot = crate::onboarding::snapshot(&handle);
    let reused = !start && snapshot.state == crate::onboarding::JobState::Running;
    crate::serve::response(id, job_snapshot_payload(&snapshot, reused))
}

pub fn auth_login_status(store: &BatonStore, id: Value, value: &Value) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let job_id = match required_job_id(args, "auth-login-status") {
        Ok(job_id) => job_id,
        Err(error) => return error.into_response(id),
    };
    let handle = match lookup_onboarding_job(&id, &job_id) {
        Ok(handle) => handle,
        Err(error) => return error,
    };
    let snapshot = crate::onboarding::snapshot(&handle);
    finalize_onboarding_job(store, &handle);
    crate::serve::response(id, crate::onboarding::snapshot_json(&snapshot))
}

pub fn auth_login_cancel(store: &BatonStore, id: Value, value: &Value) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let job_id = match required_job_id(args, "auth-login-cancel") {
        Ok(job_id) => job_id,
        Err(error) => return error.into_response(id),
    };
    let handle = match lookup_onboarding_job(&id, &job_id) {
        Ok(handle) => handle,
        Err(error) => return error,
    };
    let snapshot = crate::onboarding::cancel(&handle);
    finalize_onboarding_job(store, &handle);
    crate::serve::response(id, crate::onboarding::snapshot_json(&snapshot))
}

pub fn harness_install_plan(id: Value, value: &Value) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let provider = match required_provider(args, "harness-install-plan") {
        Ok(provider) => provider,
        Err(error) => return error.into_response(id),
    };
    crate::serve::response(
        id,
        crate::onboarding::plan_json(provider, &crate::onboarding::SystemBackend),
    )
}

pub fn harness_install(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
) -> Value {
    harness_install_with_backend(store, engine, grant_id, id, value, onboarding_backend())
}

fn harness_install_with_backend(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
    backend: std::sync::Arc<dyn crate::onboarding::OnboardingBackend>,
) -> Value {
    let response = harness_install_inner(engine, grant_id, id, value, backend);
    finalize_terminal_response(store, &response);
    response
}

/// Starts an install job without touching the store so executable discovery
/// and version probes never hold the socket's store lock.
pub(crate) fn harness_install_inner(
    engine: Option<&EnginePool>,
    grant_id: &str,
    id: Value,
    value: &Value,
    backend: std::sync::Arc<dyn crate::onboarding::OnboardingBackend>,
) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    if ["command", "argv", "shell", "script"]
        .iter()
        .any(|key| args.contains_key(*key))
    {
        return crate::serve::error_response(
            id,
            "malformed_line",
            "harness-install only accepts a built-in harness name",
        );
    }
    let provider = match required_provider(args, "harness-install") {
        Ok(provider) => provider,
        Err(error) => return error.into_response(id),
    };
    let environment = onboarding_environment(engine);
    let (handle, start) = crate::onboarding::with_registry(|registry| {
        crate::onboarding::create_install_job(
            registry,
            provider,
            grant_id,
            &environment,
            backend.as_ref(),
        )
    });
    if start {
        crate::onboarding::start_install_job(
            handle.clone(),
            provider,
            crate::paths::user_home(),
            backend,
        );
    }
    let snapshot = crate::onboarding::snapshot(&handle);
    let reused = !start && snapshot.state == crate::onboarding::JobState::Running;
    crate::serve::response(id, job_snapshot_payload(&snapshot, reused))
}

pub fn harness_install_status(store: &BatonStore, id: Value, value: &Value) -> Value {
    let args = match command_args(&id, value) {
        Ok(args) => args,
        Err(error) => return error,
    };
    let job_id = match required_job_id(args, "harness-install-status") {
        Ok(job_id) => job_id,
        Err(error) => return error.into_response(id),
    };
    let handle = match lookup_onboarding_job(&id, &job_id) {
        Ok(handle) => handle,
        Err(error) => return error,
    };
    let snapshot = crate::onboarding::snapshot(&handle);
    finalize_onboarding_job(store, &handle);
    crate::serve::response(id, crate::onboarding::snapshot_json(&snapshot))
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
    let effort = match requested_effort(
        &provider_key,
        args.get("effort").and_then(Value::as_str),
        "thread-create",
    ) {
        Ok(effort) => effort,
        Err(message) => return crate::serve::error_response(id, "malformed_line", message),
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

fn forge_str(forge: crate::git_workflow::Forge) -> &'static str {
    match forge {
        crate::git_workflow::Forge::GitHub => "github",
        crate::git_workflow::Forge::GitLab => "gitlab",
    }
}

fn clean_auth_token(token: &str) -> Option<String> {
    let trimmed = token.trim_matches(|ch: char| {
        !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_' && ch != '.'
    });
    if trimmed.is_empty() || trimmed.len() > 128 {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_gh_auth_status_output(text: &str) -> (Option<String>, Option<String>) {
    for line in text.lines() {
        let Some(after) = line.split("Logged in to ").nth(1) else {
            continue;
        };
        let parts: Vec<&str> = after.split_whitespace().collect();
        let host = parts.first().and_then(|token| clean_auth_token(token));
        let account = parts
            .iter()
            .position(|token| *token == "account" || *token == "as")
            .and_then(|index| parts.get(index + 1))
            .and_then(|token| clean_auth_token(token));
        if host.is_some() || account.is_some() {
            return (host, account);
        }
    }
    (None, None)
}

fn probe_gh_auth(cwd: &Path) -> Value {
    let gh = crate::git_workflow::gh_binary();
    let output = std::process::Command::new(&gh)
        .args(["auth", "status"])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(cwd)
        .output();
    match output {
        Ok(output) => {
            if output.status.success() {
                let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
                if !combined.contains("Logged in to ") {
                    combined.push('\n');
                    combined.push_str(&String::from_utf8_lossy(&output.stderr));
                }
                let (host, account) = parse_gh_auth_status_output(&combined);
                let detail = match (&account, &host) {
                    (Some(account), Some(host)) => format!("Signed in as {account} on {host}"),
                    (Some(account), None) => format!("Signed in as {account}"),
                    (None, Some(host)) => format!("Signed in on {host}"),
                    (None, None) => "Signed in to GitHub CLI".to_string(),
                };
                json!({
                    "installed": true,
                    "authenticated": true,
                    "host": host,
                    "account": account,
                    "detail": detail,
                })
            } else {
                json!({
                    "installed": true,
                    "authenticated": false,
                    "host": Value::Null,
                    "account": Value::Null,
                    "detail": "GitHub CLI is not signed in. Run gh auth login.",
                })
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({
            "installed": false,
            "authenticated": false,
            "host": Value::Null,
            "account": Value::Null,
            "detail": "GitHub CLI (gh) is not installed.",
        }),
        Err(_) => json!({
            "installed": true,
            "authenticated": false,
            "host": Value::Null,
            "account": Value::Null,
            "detail": "Could not inspect GitHub CLI auth status.",
        }),
    }
}

fn record_git_audit(
    store: &BatonStore,
    engine: Option<&EnginePool>,
    grant: &GrantSummary,
    thread_id: Option<&str>,
    cwd: &Path,
    action: AuditAction,
    payload: &Value,
) {
    let environment = engine
        .map(EnginePool::environment)
        .unwrap_or_else(|| "unclaimed".into());
    if let Ok(event) = audit::grant_event(
        &grant.grant_id,
        &environment,
        thread_id,
        Some(&cwd.display().to_string()),
        action,
        payload,
    ) {
        let _ = store.append_audit_event(&event);
    }
}

pub fn git_workflow_status(
    store: &BatonStore,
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
    let (cwd, _thread_id) = match resolve_git_target_cwd(store, grant, id.clone(), args) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let gh_auth = probe_gh_auth(&cwd);
    match crate::git_workflow::inspect(&cwd) {
        Ok(status) => {
            let targets: Vec<Value> = crate::git_workflow::list_push_targets(&cwd)
                .unwrap_or_default()
                .into_iter()
                .map(|target| {
                    json!({
                        "remote": target.remote,
                        "local_branch": target.local_branch,
                        "remote_branch": target.remote_branch,
                        "upstream": target.upstream,
                        "ahead": target.ahead,
                        "behind": target.behind,
                    })
                })
                .collect();
            crate::serve::response(
                id,
                json!({
                    "cwd": cwd.display().to_string(),
                    "is_repo": true,
                    "branch": status.branch,
                    "forge": forge_str(status.forge),
                    "staged_count": status.staged.len(),
                    "unstaged_count": status.unstaged.len(),
                    "untracked_count": status.untracked.len(),
                    "conflicts": status.conflicts,
                    "operation": status.operation,
                    "push_targets": targets,
                    "gh_auth": gh_auth,
                    "error": Value::Null,
                }),
            )
        }
        Err(error) => crate::serve::response(
            id,
            json!({
                "cwd": cwd.display().to_string(),
                "is_repo": false,
                "branch": Value::Null,
                "forge": Value::Null,
                "staged_count": 0,
                "unstaged_count": 0,
                "untracked_count": 0,
                "conflicts": false,
                "operation": Value::Null,
                "push_targets": [],
                "gh_auth": gh_auth,
                "error": error.to_string(),
            }),
        ),
    }
}

pub fn git_branches(store: &BatonStore, grant: &GrantSummary, id: Value, value: &Value) -> Value {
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
    let query = match args.get("query") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.trim()),
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-branches args.query must be a string",
            )
        }
    };
    match crate::git_workflow::list_branches(&cwd, query) {
        Ok(list) => {
            let detached = list.current.is_none();
            let branches: Vec<Value> = list
                .branches
                .iter()
                .map(|branch| {
                    json!({
                        "name": branch.name,
                        "current": branch.current,
                        "upstream": branch.upstream,
                        "committed_at": branch.committed_at,
                    })
                })
                .collect();
            let remotes: Vec<Value> = list
                .remotes
                .iter()
                .map(|remote| {
                    json!({
                        "name": remote.name,
                        "local_name": remote.local_name,
                        "committed_at": remote.committed_at,
                    })
                })
                .collect();
            crate::serve::response(
                id,
                json!({
                    "cwd": cwd.display().to_string(),
                    "is_repo": true,
                    "current": list.current,
                    "detached": detached,
                    "branches": branches,
                    "remotes": remotes,
                    "changed_files": list.changed_files,
                    "operation": list.operation,
                    "conflicts": list.conflicts,
                    "status_error": list.status_error,
                    "error": Value::Null,
                }),
            )
        }
        Err(error) => crate::serve::response(
            id,
            json!({
                "cwd": cwd.display().to_string(),
                "is_repo": false,
                "current": Value::Null,
                "detached": false,
                "branches": [],
                "remotes": [],
                "changed_files": 0,
                "operation": Value::Null,
                "conflicts": false,
                "status_error": Value::Null,
                "error": error.to_string(),
            }),
        ),
    }
}

pub fn git_switch_branch(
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
    let branch = match args.get("branch") {
        None => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-switch-branch args.branch is required",
            )
        }
        Some(Value::String(text)) => text.trim().to_string(),
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-switch-branch args.branch must be a string",
            )
        }
    };
    if branch.is_empty() {
        return crate::serve::error_response(
            id,
            "malformed_line",
            "git-switch-branch args.branch must not be empty",
        );
    }
    let create = match args.get("create") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-switch-branch args.create must be a boolean",
            )
        }
    };
    let start_point = match args.get("start_point") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-switch-branch args.start_point must be a string",
            )
        }
    };
    if start_point.is_some() && !create {
        return crate::serve::error_response(
            id,
            "malformed_line",
            "git-switch-branch args.start_point needs create",
        );
    }
    if let Err(message) = crate::git_workflow::validate_branch_name(&branch) {
        return crate::serve::error_response(id, "malformed_line", message.to_string());
    }
    if let Some(start_point) = start_point.as_deref() {
        if let Err(message) = crate::git_workflow::validate_branch_name(start_point) {
            return crate::serve::error_response(
                id,
                "malformed_line",
                format!("start point: {message}"),
            );
        }
    }
    let outcome =
        match crate::git_workflow::switch_branch(&cwd, &branch, create, start_point.as_deref()) {
            Ok(outcome) => outcome,
            Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
        };
    let payload = json!({
        "branch": outcome.branch.clone(),
        "previous": outcome.previous.clone(),
        "created": outcome.created,
        "tracking": outcome.tracking.clone(),
    });
    record_git_audit(
        store,
        engine,
        grant,
        thread_id.as_deref(),
        &cwd,
        AuditAction::GitSwitch,
        &payload,
    );
    crate::serve::response(
        id,
        json!({
            "cwd": cwd.display().to_string(),
            "branch": outcome.branch,
            "previous": outcome.previous,
            "created": outcome.created,
            "tracking": outcome.tracking,
        }),
    )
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
    record_git_audit(
        store,
        engine,
        grant,
        thread_id.as_deref(),
        &cwd,
        AuditAction::GitCommit,
        &json!({
            "sha": outcome.sha,
            "files": outcome.files,
            "mode": match mode {
                crate::git_workflow::CommitMode::All => "all",
                crate::git_workflow::CommitMode::Staged => "staged",
            },
        }),
    );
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

pub fn git_push(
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
    let remote = match args.get("remote") {
        None | Some(Value::Null) => "origin",
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                "origin"
            } else {
                trimmed
            }
        }
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-push args.remote must be a string",
            )
        }
    };
    let plan = match crate::git_workflow::plan_push(&cwd, remote) {
        Ok(plan) => plan,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    let outcome = match crate::git_workflow::push(&plan) {
        Ok(outcome) => outcome,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    record_git_audit(
        store,
        engine,
        grant,
        thread_id.as_deref(),
        &cwd,
        AuditAction::GitPush,
        &json!({
            "remote": outcome.remote,
            "branch": plan.branch,
            "remote_branch": outcome.remote_branch,
            "head": plan.head,
            "upstream": outcome.upstream,
        }),
    );
    crate::serve::response(
        id,
        json!({
            "remote": outcome.remote,
            "branch": plan.branch,
            "remote_branch": outcome.remote_branch,
            "upstream": outcome.upstream,
            "head": plan.head,
        }),
    )
}

pub fn git_pr_create(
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
    let title = match args.get("title") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-pr-create args.title must be a string",
            )
        }
    };
    let plan = match crate::git_workflow::plan_pr(&cwd, title) {
        Ok(plan) => plan,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    let outcome = match crate::git_workflow::create_pr(&plan) {
        Ok(outcome) => outcome,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    let forge = forge_str(outcome.forge);
    record_git_audit(
        store,
        engine,
        grant,
        thread_id.as_deref(),
        &cwd,
        AuditAction::GitPr,
        &json!({
            "url": outcome.url,
            "number": outcome.number,
            "branch": plan.branch,
            "base": plan.base,
            "forge": forge,
        }),
    );
    crate::serve::response(
        id,
        json!({
            "url": outcome.url,
            "number": outcome.number,
            "title": plan.title,
            "branch": plan.branch,
            "base": plan.base,
            "forge": forge,
        }),
    )
}

pub fn git_pr_review(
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
    let Some(action) = args
        .get("action")
        .and_then(Value::as_str)
        .and_then(crate::git_workflow::PrReviewAction::parse)
    else {
        return crate::serve::error_response(
            id,
            "malformed_line",
            "git-pr-review args.action must be approve, comment, or request-changes",
        );
    };
    let body = match args.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
        Some(_) => {
            return crate::serve::error_response(
                id,
                "malformed_line",
                "git-pr-review args.body must be a string",
            )
        }
    };
    let plan = match crate::git_workflow::plan_review(&cwd, action, body) {
        Ok(plan) => plan,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    if let Err(error) = crate::git_workflow::review(&plan) {
        return crate::serve::error_response(id, "git_error", error.to_string());
    }
    let forge = forge_str(plan.forge);
    record_git_audit(
        store,
        engine,
        grant,
        thread_id.as_deref(),
        &cwd,
        AuditAction::GitReview,
        &json!({
            "number": plan.number,
            "url": plan.url,
            "action": action.as_str(),
            "forge": forge,
        }),
    );
    crate::serve::response(
        id,
        json!({
            "number": plan.number,
            "url": plan.url,
            "title": plan.title,
            "action": action.as_str(),
            "forge": forge,
        }),
    )
}

pub fn git_pr_merge(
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
    let method_str = args
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("squash");
    let Some(method) = crate::git_workflow::PrMergeMethod::parse(method_str) else {
        return crate::serve::error_response(
            id,
            "malformed_line",
            "git-pr-merge args.method must be squash, merge, or rebase",
        );
    };
    let plan = match crate::git_workflow::plan_merge(&cwd, method) {
        Ok(plan) => plan,
        Err(error) => return crate::serve::error_response(id, "git_error", error.to_string()),
    };
    if let Err(error) = crate::git_workflow::merge(&plan) {
        return crate::serve::error_response(id, "git_error", error.to_string());
    }
    let forge = forge_str(plan.forge);
    record_git_audit(
        store,
        engine,
        grant,
        thread_id.as_deref(),
        &cwd,
        AuditAction::GitMerge,
        &json!({
            "number": plan.number,
            "url": plan.url,
            "method": method.as_str(),
            "forge": forge,
        }),
    );
    crate::serve::response(
        id,
        json!({
            "number": plan.number,
            "url": plan.url,
            "title": plan.title,
            "method": method.as_str(),
            "forge": forge,
        }),
    )
}

/// Reads the managed update policy and returns the mode, an optional denial
/// message, and the feed URL to use.
fn update_target() -> std::result::Result<(String, Option<String>, String), String> {
    let policy = crate::policy::load()
        .map_err(|error| format!("Baton could not read its update policy: {error}"))?;
    let mode = policy
        .as_ref()
        .map(|policy| policy.update_mode())
        .unwrap_or("auto")
        .to_string();
    if let Some(reason) = policy.as_ref().and_then(|policy| policy.update_denial()) {
        return Ok((mode, Some(reason), String::new()));
    }
    let feed = policy
        .as_ref()
        .and_then(|policy| policy.update_feed_url())
        .unwrap_or(crate::updater::DEFAULT_FEED_URL)
        .to_string();
    Ok((mode, None, feed))
}

fn update_failure_message(error: &anyhow::Error) -> String {
    let text = format!("{error:#}").to_ascii_lowercase();
    if text.contains("checksum") {
        "The update failed its integrity check, so nothing changed. Try again later.".to_string()
    } else if text.contains("older version") {
        "This install is newer than the published version.".to_string()
    } else if text.contains("permission denied")
        || text.contains("cannot create")
        || text.contains("cannot replace")
        || text.contains("cannot move")
        || text.contains("cannot write")
        || text.contains("read-only")
    {
        "Baton Helper could not replace this install. Download the latest installer and run it again."
            .to_string()
    } else if text.contains("reach")
        || text.contains("timed out")
        || text.contains("connect")
        || text.contains("dns")
        || text.contains("status")
    {
        "Could not reach the update service. Check your connection and try again.".to_string()
    } else {
        "Baton Helper could not update. Try again later or download the latest installer."
            .to_string()
    }
}

/// Reports whether a newer helper is published without downloading it. This
/// never returns a credential and never touches the network for a development
/// build, a managed install, or a policy that disables updates.
pub fn update_check(id: Value) -> Value {
    let current = env!("CARGO_PKG_VERSION");
    let (mode, denial, feed) = match update_target() {
        Ok(value) => value,
        Err(message) => {
            return crate::serve::response(
                id,
                json!({
                    "ok": false,
                    "current": current,
                    "latest": Value::Null,
                    "available": false,
                    "mode": "auto",
                    "feed": Value::Null,
                    "eligible": false,
                    "message": message,
                }),
            )
        }
    };
    if let Some(reason) = denial {
        return crate::serve::response(
            id,
            json!({
                "ok": true,
                "current": current,
                "latest": Value::Null,
                "available": false,
                "mode": mode,
                "feed": Value::Null,
                "eligible": false,
                "message": reason,
            }),
        );
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return crate::serve::response(
                id,
                json!({
                    "ok": false,
                    "current": current,
                    "latest": Value::Null,
                    "available": false,
                    "mode": mode,
                    "feed": feed,
                    "eligible": false,
                    "message": format!("Baton could not locate its own executable: {error}"),
                }),
            )
        }
    };
    if let Some(reason) = crate::updater::update_block_reason(&exe) {
        return crate::serve::response(
            id,
            json!({
                "ok": true,
                "current": current,
                "latest": Value::Null,
                "available": false,
                "mode": mode,
                "feed": feed,
                "eligible": false,
                "message": reason,
            }),
        );
    }
    match crate::updater::check_feed(&feed) {
        Ok(check) => crate::serve::response(
            id,
            json!({
                "ok": true,
                "current": check.current,
                "latest": check.latest,
                "available": check.available,
                "mode": mode,
                "feed": check.feed_url,
                "eligible": true,
                "message": if check.available {
                    format!("Baton Helper {} is available.", check.latest)
                } else {
                    "Baton Helper is up to date.".to_string()
                },
            }),
        ),
        Err(error) => crate::serve::response(
            id,
            json!({
                "ok": false,
                "current": current,
                "latest": Value::Null,
                "available": false,
                "mode": mode,
                "feed": feed,
                "eligible": true,
                "message": update_failure_message(&error),
            }),
        ),
    }
}

/// Downloads the feed archive, verifies the SHA-256 and `--version`, and
/// replaces the installed helper. Refuses builds that cannot replace
/// themselves and installs managed by a package owner.
pub fn update_apply(id: Value) -> Value {
    let current = env!("CARGO_PKG_VERSION");
    let (mode, denial, feed) = match update_target() {
        Ok(value) => value,
        Err(message) => {
            return crate::serve::response(
                id,
                json!({
                    "ok": false,
                    "updated": false,
                    "current": current,
                    "mode": "auto",
                    "message": message,
                }),
            )
        }
    };
    if let Some(reason) = denial {
        return crate::serve::response(
            id,
            json!({
                "ok": true,
                "updated": false,
                "current": current,
                "mode": mode,
                "message": reason,
            }),
        );
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return crate::serve::response(
                id,
                json!({
                    "ok": false,
                    "updated": false,
                    "current": current,
                    "mode": mode,
                    "message": format!("Baton could not locate its own executable: {error}"),
                }),
            )
        }
    };
    if let Some(reason) = crate::updater::update_block_reason(&exe) {
        return crate::serve::response(
            id,
            json!({
                "ok": true,
                "updated": false,
                "current": current,
                "mode": mode,
                "message": reason,
            }),
        );
    }
    match crate::updater::update_from_feed(&feed, &exe) {
        Ok(outcome) => {
            let updated = outcome.starts_with("updated to");
            let message = if updated {
                format!(
                    "Baton Helper updated to {}. Restart Baton to use the new version.",
                    outcome.trim_start_matches("updated to ")
                )
            } else {
                "Baton Helper is already up to date.".to_string()
            };
            crate::serve::response(
                id,
                json!({
                    "ok": true,
                    "updated": updated,
                    "current": current,
                    "mode": mode,
                    "message": message,
                }),
            )
        }
        Err(error) => crate::serve::response(
            id,
            json!({
                "ok": false,
                "updated": false,
                "current": current,
                "mode": mode,
                "message": update_failure_message(&error),
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn speech_transcribe_validates_args_and_reports_audits() {
        let home = tempfile::tempdir().unwrap();
        let (response, audit) = speech_transcribe(
            home.path(),
            json!(4),
            &json!({"args": {"mime": "audio/wav"}}),
        );
        assert_eq!(response["id"], 4);
        assert_eq!(response["error"]["code"], "malformed_line");
        assert_eq!(audit.backend, "none");
        assert!(!audit.ok);

        let (response, audit) = speech_transcribe(
            home.path(),
            json!(5),
            &json!({"args": {"audio_base64": "!!!", "mime": "audio/wav"}}),
        );
        assert_eq!(response["id"], 5);
        assert_eq!(response["error"]["code"], "invalid_audio");
        assert!(response["error"]["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("base64"));
        assert_eq!(audit.bytes, 0);
        assert!(!audit.ok);

        let (response, audit) = speech_transcribe(
            home.path(),
            json!(6),
            &json!({"args": {"audio_base64": "UklGRg==", "mime": "text/plain"}}),
        );
        assert_eq!(response["error"]["code"], "unsupported_audio");
        assert!(!audit.ok);
    }

    #[test]
    fn update_check_reports_development_builds_without_network_access() {
        let checked = update_check(json!(1));
        assert_eq!(checked["ok"], true, "{checked}");
        assert_eq!(checked["result"]["eligible"], false, "{checked}");
        assert_eq!(checked["result"]["available"], false, "{checked}");
        assert!(checked["result"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("source build"));
    }

    #[test]
    fn update_failures_are_explained_in_plain_language() {
        let checksum = anyhow::anyhow!("update archive checksum mismatch");
        assert!(update_failure_message(&checksum).contains("integrity check"));
        let permission = anyhow::anyhow!("cannot replace /usr/bin/baton: Permission denied");
        assert!(update_failure_message(&permission).contains("latest installer"));
        let network = anyhow::anyhow!("cannot reach the update feed: connection refused");
        assert!(update_failure_message(&network).contains("Check your connection"));
        let older = anyhow::anyhow!("update feed offers older version 0.1.0; running 0.2.0");
        assert!(update_failure_message(&older).contains("newer than the published version"));
    }

    #[test]
    fn requested_effort_clears_ui_sentinels_and_rejects_unknown_levels() {
        let codex = ProviderKey::parse("codex").unwrap();
        assert_eq!(requested_effort(&codex, None, "thread-create"), Ok(None));
        assert_eq!(
            requested_effort(&codex, Some("default"), "thread-create"),
            Ok(None)
        );
        assert_eq!(
            requested_effort(&codex, Some("off"), "thread-create"),
            Ok(None)
        );
        assert_eq!(
            requested_effort(&codex, Some("high"), "thread-create"),
            Ok(Some("high".to_string()))
        );
        assert_eq!(
            requested_effort(&codex, Some("ultra"), "thread-create"),
            Err("thread-create args.effort is not offered by this harness".to_string())
        );
    }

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
    fn thread_json_names_the_project_root_for_a_worktree_thread() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q"]);
        git(repo.path(), &["config", "user.email", "test@example.com"]);
        git(repo.path(), &["config", "user.name", "Test"]);
        std::fs::write(repo.path().join("README.md"), "fixture\n").unwrap();
        git(repo.path(), &["add", "README.md"]);
        git(repo.path(), &["commit", "-q", "-m", "fixture"]);
        let root = crate::worktree::repo_root(repo.path()).unwrap();
        let home = tempfile::tempdir().unwrap();
        let created = crate::worktree::create_named(home.path(), &root, "feature/json").unwrap();
        let store = BatonStore::memory().unwrap();
        let row = store
            .create_thread(NewThread {
                title: "worktree thread".into(),
                cwd: created.path.to_string_lossy().to_string(),
                current_provider: ProviderId::Claude,
                provider_key: None,
                current_model: None,
            })
            .unwrap();
        let payload = thread_json(&row);
        let expected = std::fs::canonicalize(&root).unwrap();
        assert_eq!(
            std::fs::canonicalize(payload["project_root"].as_str().unwrap()).unwrap(),
            expected
        );
        assert_ne!(
            std::fs::canonicalize(payload["cwd"].as_str().unwrap()).unwrap(),
            expected
        );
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

    #[test]
    fn parse_gh_auth_status_extracts_host_and_account_without_tokens() {
        let output = "github.com\n  ✓ Logged in to github.com account billy-enrizky (keyring)\n  - Token: gho_SUPERSECRETTOKEN123\n";
        let (host, account) = parse_gh_auth_status_output(output);
        assert_eq!(host.as_deref(), Some("github.com"));
        assert_eq!(account.as_deref(), Some("billy-enrizky"));
    }

    #[test]
    fn git_push_and_workflow_status_push_to_bare_remote_and_audit() {
        let temp = tempfile::tempdir().unwrap();
        let remote = temp.path().join("origin.git");
        std::fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "--bare", "-q"]);

        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Baton Tester"]);
        git(&repo, &["config", "user.email", "tester@baton.test"]);
        git(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "initial"]);

        let store = BatonStore::memory().unwrap();
        let grant = GrantSummary {
            grant_id: "grant-push".to_string(),
            label: Some("test".to_string()),
            scopes: vec!["read".to_string(), "operate".to_string()],
            permission_ceiling: crate::types::PermissionMode::Default.as_str().to_string(),
            project_allowlist: Vec::new(),
            issued_at: "2026-12-25T00:00:00Z".to_string(),
            expires_at: "2026-12-26T00:00:00Z".to_string(),
            revoked_at: None,
        };

        let status = git_workflow_status(&store, &grant, json!(1), &json!({"args": {"cwd": repo}}));
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["result"]["is_repo"], true);
        assert_eq!(status["result"]["branch"], "main");
        assert_eq!(status["result"]["push_targets"][0]["remote"], "origin");
        assert!(!status.to_string().contains("gho_"));

        let pushed = git_push(
            &store,
            None,
            &grant,
            json!(2),
            &json!({"args": {"cwd": repo, "remote": "origin"}}),
        );
        assert_eq!(pushed["ok"], true, "{pushed}");
        assert_eq!(pushed["result"]["remote"], "origin");
        assert_eq!(pushed["result"]["branch"], "main");
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "git.push"));
        let remote_head = git(&remote, &["rev-parse", "refs/heads/main"]);
        assert_eq!(remote_head, git(&repo, &["rev-parse", "HEAD"]));
    }

    #[test]
    fn git_branches_and_switch_branch_validate_and_audit() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Baton Tester"]);
        git(&repo, &["config", "user.email", "tester@baton.test"]);
        std::fs::write(repo.join("README.md"), "initial\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["branch", "feature"]);

        let store = BatonStore::memory().unwrap();
        let grant = GrantSummary {
            grant_id: "grant-branches".to_string(),
            label: Some("test".to_string()),
            scopes: vec!["read".to_string(), "operate".to_string()],
            permission_ceiling: crate::types::PermissionMode::Default.as_str().to_string(),
            project_allowlist: Vec::new(),
            issued_at: "2026-12-25T00:00:00Z".to_string(),
            expires_at: "2026-12-26T00:00:00Z".to_string(),
            revoked_at: None,
        };

        let listed = git_branches(&store, &grant, json!(1), &json!({"args": {"cwd": repo}}));
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["result"]["is_repo"], true);
        assert_eq!(listed["result"]["current"], "main");
        assert_eq!(listed["result"]["changed_files"], 0);
        assert_eq!(listed["result"]["conflicts"], false);
        assert_eq!(listed["result"]["branches"][0]["name"], "main");
        assert!(listed["result"]["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch["name"] == "feature"));

        let bad_query = git_branches(
            &store,
            &grant,
            json!(2),
            &json!({"args": {"cwd": repo, "query": 4}}),
        );
        assert_eq!(bad_query["error"]["code"], "malformed_line");

        let switched = git_switch_branch(
            &store,
            None,
            &grant,
            json!(3),
            &json!({"args": {"cwd": repo, "branch": "feature"}}),
        );
        assert_eq!(switched["ok"], true, "{switched}");
        assert_eq!(switched["result"]["branch"], "feature");
        assert_eq!(switched["result"]["previous"], "main");
        assert_eq!(switched["result"]["created"], false);
        assert_eq!(git(&repo, &["branch", "--show-current"]), "feature");

        std::fs::write(repo.join("dirty.txt"), "changed\n").unwrap();
        let dirty_list = git_branches(&store, &grant, json!(31), &json!({"args": {"cwd": repo}}));
        assert_eq!(dirty_list["result"]["changed_files"], 1, "{dirty_list}");
        let blocked = git_switch_branch(
            &store,
            None,
            &grant,
            json!(32),
            &json!({"args": {"cwd": repo, "branch": "main"}}),
        );
        assert_eq!(blocked["error"]["code"], "git_error");
        assert_eq!(
            blocked["error"]["message"],
            "Commit or discard 1 changed file before switching branches."
        );
        std::fs::remove_file(repo.join("dirty.txt")).unwrap();

        let created = git_switch_branch(
            &store,
            None,
            &grant,
            json!(4),
            &json!({"args": {"cwd": repo, "branch": "feature-two", "create": true}}),
        );
        assert_eq!(created["ok"], true, "{created}");
        assert_eq!(created["result"]["created"], true);

        assert_eq!(
            store
                .list_audit_events(20)
                .unwrap()
                .iter()
                .filter(|event| event.action == "git.switch")
                .count(),
            2
        );

        for (id, args) in [
            (5, json!({"cwd": repo, "branch": "bad name"})),
            (6, json!({"cwd": repo})),
            (7, json!({"cwd": repo, "branch": "x", "create": "yes"})),
            (
                8,
                json!({"cwd": repo, "branch": "main", "start_point": "feature"}),
            ),
        ] {
            let refused =
                git_switch_branch(&store, None, &grant, json!(id), &json!({"args": args}));
            assert_eq!(
                refused["error"]["code"], "malformed_line",
                "{id}: {refused}"
            );
        }
        let missing = git_switch_branch(
            &store,
            None,
            &grant,
            json!(9),
            &json!({"args": {"cwd": repo, "branch": "no-such-branch"}}),
        );
        assert_eq!(missing["error"]["code"], "git_error");
        assert_eq!(
            store
                .list_audit_events(20)
                .unwrap()
                .iter()
                .filter(|event| event.action == "git.switch")
                .count(),
            2,
            "failed switches write no audit row"
        );

        let not_repo = git_branches(
            &store,
            &grant,
            json!(10),
            &json!({"args": {"cwd": temp.path()}}),
        );
        assert_eq!(not_repo["ok"], true, "{not_repo}");
        assert_eq!(not_repo["result"]["is_repo"], false);
        assert!(not_repo["result"]["error"].is_string());
    }

    fn mock_http(
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (String, std::thread::JoinHandle<(String, usize)>) {
        use std::io::{Read, Write};
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let body = body.to_string();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            loop {
                let mut buffer = [0u8; 1024];
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        request.extend_from_slice(&buffer[..count]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let mut response = format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (name, value) in &headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str("\r\n");
            response.push_str(&body);
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
            drop(stream);
            std::thread::sleep(Duration::from_millis(100));
            listener.set_nonblocking(true).unwrap();
            let mut extra = 0;
            while listener.accept().is_ok() {
                extra += 1;
            }
            (String::from_utf8_lossy(&request).to_string(), extra)
        });
        (format!("http://{address}/v1"), handle)
    }

    #[test]
    fn auth_options_describes_sources_without_returning_secrets() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"apiKey":"sk-hidden-auth-options"}}"#,
        )
        .unwrap();
        let options = auth_options(home.path());
        let text = options.to_string();
        assert!(!text.contains("sk-hidden-auth-options"), "{text}");
        let sources = options["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 6);
        let vertex = sources
            .iter()
            .find(|source| source["id"] == "vertex")
            .expect("vertex source");
        assert_eq!(vertex["label"], "Google Vertex AI");
        let providers = vertex["providers"].as_array().unwrap();
        assert!(providers.iter().any(|provider| provider == "claude"));
        assert!(providers.iter().any(|provider| provider == "antigravity"));
        assert!(!providers.iter().any(|provider| provider == "codex"));
        assert!(vertex["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "project_id"));
        let vercel = sources
            .iter()
            .find(|source| source["id"] == "vercel")
            .unwrap();
        assert_eq!(
            vercel["default_endpoints"]["claude"],
            "https://ai-gateway.vercel.sh"
        );
        assert!(options["aws_profiles"].is_array());
        assert!(options["keychain_available"].is_boolean());
        assert!(options["env_file_path"]
            .as_str()
            .unwrap()
            .ends_with("secrets.env"));
    }

    #[test]
    fn auth_save_falls_back_to_secrets_env_and_never_writes_inline_keys() {
        let home = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let response = auth_save_with_keychain(
            home.path(),
            &store,
            None,
            "grant-auth",
            json!(1),
            &json!({"args": {
                "provider": "codex",
                "profile": "work",
                "source": "third-party",
                "key": "sk-save-secret",
                "endpoint": "https://gateway.example/v1",
                "model": "gateway-model",
            }}),
            None,
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["provider"], "codex");
        assert_eq!(response["result"]["profile"], "work");
        assert_eq!(response["result"]["source"], "third-party");
        assert_eq!(response["result"]["storage"], "env-file");
        assert_eq!(response["result"]["activated"], true);
        assert_eq!(response["result"]["mode"], "api");

        let raw = std::fs::read_to_string(home.path().join("config.json")).unwrap();
        assert!(!raw.contains("sk-save-secret"), "{raw}");
        let file = config::load_config_file(home.path()).unwrap();
        assert_eq!(file.env_file.as_deref(), Some("~/secrets.env"));
        let entry = &file.profiles["codex"]["work"];
        assert_eq!(entry.mode, Some(AuthMode::Api));
        assert!(entry.api_key.is_none());
        assert!(entry.api_key_keychain.is_none());
        assert_eq!(entry.api_key_env.as_deref(), Some("BATON_KEY_CODEX_WORK"));
        assert_eq!(entry.api_source.as_deref(), Some("third-party"));
        assert_eq!(
            entry.api_env.get("OPENAI_BASE_URL").map(String::as_str),
            Some("https://gateway.example/v1")
        );
        assert_eq!(file.active_profiles["codex"], "work");
        assert_eq!(
            file.default_models
                .as_ref()
                .unwrap()
                .get("codex/work")
                .map(String::as_str),
            Some("gateway-model")
        );

        let env_path = env_file::expand(home.path(), "~/secrets.env").unwrap();
        assert_eq!(
            env_file::read_key(&env_path, "BATON_KEY_CODEX_WORK")
                .unwrap()
                .as_deref(),
            Some("sk-save-secret")
        );
        let resolved = config::resolve_provider_config_pinned(
            ProviderId::Codex,
            home.path(),
            home.path(),
            None,
            None,
            None,
            Some("work"),
        );
        assert_eq!(resolved.api_key.as_deref(), Some("sk-save-secret"));
        assert_eq!(resolved.mode, AuthMode::Api);
        assert_eq!(resolved.api_source, Some(ApiSource::ThirdParty));
        assert_eq!(resolved.model, "gateway-model");

        let events = store.list_audit_events(10).unwrap();
        let event = events
            .iter()
            .find(|event| event.action == "settings.write")
            .expect("auth-save audit row");
        assert!(!format!("{event:?}").contains("sk-save-secret"));
        assert_eq!(event.target.as_deref(), Some("codex"));
    }

    #[cfg(unix)]
    #[test]
    fn auth_save_prefers_keychain_replaces_accounts_and_rolls_back_on_commit_error() {
        let home = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();
        let keychain_root = tempfile::tempdir().unwrap();
        let keychain = Keychain::with_command(
            keychain::Kind::Security,
            keychain::fake_security(keychain_root.path()),
        );
        let first = auth_save_with_keychain(
            home.path(),
            &store,
            None,
            "grant-keychain",
            json!(1),
            &json!({"args": {
                "provider": "codex",
                "source": "direct",
                "key": "sk-keychain-one",
            }}),
            Some(&keychain),
        );
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["result"]["storage"], "keychain");
        assert_eq!(first["result"]["profile"], "default");
        let raw = std::fs::read_to_string(home.path().join("config.json")).unwrap();
        assert!(!raw.contains("sk-keychain-one"), "{raw}");
        let file = config::load_config_file(home.path()).unwrap();
        let entry = &file.providers["codex"];
        assert!(entry.api_key.is_none());
        assert!(entry.api_key_env.is_none());
        let first_account = entry
            .api_key_keychain
            .clone()
            .expect("keychain account recorded");
        assert!(first_account.starts_with("codex-"));
        let store_dir = keychain_root.path().join("store");
        assert_eq!(
            std::fs::read_to_string(store_dir.join(&first_account)).unwrap(),
            "sk-keychain-one"
        );

        let second = auth_save_with_keychain(
            home.path(),
            &store,
            None,
            "grant-keychain",
            json!(2),
            &json!({"args": {
                "provider": "codex",
                "source": "direct",
                "key": "sk-keychain-two",
            }}),
            Some(&keychain),
        );
        assert_eq!(second["ok"], true, "{second}");
        let file = config::load_config_file(home.path()).unwrap();
        let second_account = file.providers["codex"]
            .api_key_keychain
            .clone()
            .expect("replacement account");
        assert_ne!(first_account, second_account);
        assert!(!store_dir.join(&first_account).exists());
        assert_eq!(
            std::fs::read_to_string(store_dir.join(&second_account)).unwrap(),
            "sk-keychain-two"
        );

        let failing_home = tempfile::tempdir().unwrap();
        std::fs::write(failing_home.path().join("config.json"), "{}").unwrap();
        let blocker = failing_home
            .path()
            .join(format!(".config.json.{}.tmp", std::process::id()));
        std::fs::create_dir(&blocker).unwrap();
        let failed = auth_save_with_keychain(
            failing_home.path(),
            &store,
            None,
            "grant-keychain",
            json!(3),
            &json!({"args": {
                "provider": "codex",
                "source": "direct",
                "key": "sk-keychain-rollback",
            }}),
            Some(&keychain),
        );
        assert_eq!(failed["ok"], false, "{failed}");
        assert_eq!(failed["error"]["code"], "internal", "{failed}");
        let leftovers: Vec<PathBuf> = std::fs::read_dir(&store_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        assert_eq!(
            leftovers,
            vec![store_dir.join(&second_account)],
            "the failed save left a new keychain item behind"
        );
    }

    #[test]
    fn auth_api_key_uses_secrets_env_and_keeps_the_active_profile() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"activeProfiles":{"codex":"work"},"profiles":{"codex":{"work":{}}}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let response = set_api_key_with_keychain(
            home.path(),
            &store,
            None,
            "grant-legacy",
            json!(1),
            &json!({"args": {"provider": "codex", "key": "sk-legacy-key"}}),
            None,
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["provider"], "codex");
        assert_eq!(response["result"]["mode"], "api");
        assert_eq!(response["result"]["profile"], "work");
        assert_eq!(response["result"]["storage"], "env-file");
        let raw = std::fs::read_to_string(home.path().join("config.json")).unwrap();
        assert!(!raw.contains("sk-legacy-key"), "{raw}");
        let file = config::load_config_file(home.path()).unwrap();
        let entry = &file.profiles["codex"]["work"];
        assert!(entry.api_key.is_none());
        assert_eq!(entry.api_key_env.as_deref(), Some("BATON_KEY_CODEX_WORK"));
        let env_path = env_file::expand(home.path(), "~/secrets.env").unwrap();
        assert_eq!(
            env_file::read_key(&env_path, "BATON_KEY_CODEX_WORK")
                .unwrap()
                .as_deref(),
            Some("sk-legacy-key")
        );
    }

    #[test]
    fn auth_test_probes_a_loopback_gateway_and_dedupes_models() {
        let home = tempfile::tempdir().unwrap();
        let (endpoint, handle) = mock_http(
            200,
            &[],
            r#"{"data":[{"id":"model-a"},{"id":"model-a"},{"id":"model-b"}]}"#,
        );
        let response = auth_test(
            home.path(),
            json!(1),
            &json!({"args": {
                "provider": "codex",
                "source": "third-party",
                "key": "sk-probe-secret",
                "endpoint": endpoint,
            }}),
        );
        let (request, extra) = handle.join().unwrap();
        assert_eq!(extra, 0);
        assert!(request.starts_with("GET /v1/models "), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-probe-secret"),
            "{request}"
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["ok"], true, "{response}");
        assert_eq!(response["result"]["status_code"], 200);
        assert_eq!(response["result"]["models"], json!(["model-a", "model-b"]));
        assert!(!response.to_string().contains("sk-probe-secret"));
    }

    #[test]
    fn auth_test_reports_a_rejected_key_without_echoing_it() {
        let home = tempfile::tempdir().unwrap();
        let (endpoint, handle) = mock_http(
            401,
            &[],
            r#"{"error":{"message":"invalid key sk-probe-secret"}}"#,
        );
        let response = auth_test(
            home.path(),
            json!(1),
            &json!({"args": {
                "provider": "codex",
                "source": "third-party",
                "key": "sk-probe-secret",
                "endpoint": endpoint,
            }}),
        );
        let _ = handle.join().unwrap();
        assert_eq!(response["result"]["ok"], false, "{response}");
        assert_eq!(response["result"]["status_code"], 401);
        assert_eq!(response["result"]["message"], "The API key was rejected.");
        assert!(!response["result"]["hint"].as_str().unwrap().is_empty());
        assert!(!response.to_string().contains("sk-probe-secret"));
    }

    #[test]
    fn auth_test_refuses_redirects_and_reports_unreachable_endpoints() {
        let home = tempfile::tempdir().unwrap();
        let (endpoint, handle) = mock_http(
            302,
            &[("Location", "https://example.com/elsewhere")],
            "redirect",
        );
        let redirect = auth_test(
            home.path(),
            json!(1),
            &json!({"args": {
                "provider": "codex",
                "source": "third-party",
                "key": "sk-redirect",
                "endpoint": endpoint,
            }}),
        );
        let (_request, extra) = handle.join().unwrap();
        assert_eq!(extra, 0, "the probe followed a redirect");
        assert_eq!(redirect["result"]["ok"], false, "{redirect}");
        assert_eq!(redirect["result"]["status_code"], 302);
        assert!(redirect["result"]["message"]
            .as_str()
            .unwrap()
            .contains("redirect"));

        // Keep the listener bound while the probe runs. Dropping it first
        // lets another test bind the same ephemeral port and answer the
        // request with its own mock response. Accept once and close without
        // a reply so the probe sees an unreachable endpoint without a port
        // race.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let unreachable_server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Ok((stream, _)) = listener.accept() {
                    drop(stream);
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let unreachable = auth_test(
            home.path(),
            json!(2),
            &json!({"args": {
                "provider": "codex",
                "source": "third-party",
                "key": "sk-unreachable",
                "endpoint": format!("http://{address}/v1"),
            }}),
        );
        unreachable_server.join().unwrap();
        assert_eq!(unreachable["result"]["ok"], false, "{unreachable}");
        assert!(unreachable["result"]["status_code"].is_null());
        assert!(
            unreachable["result"]["message"]
                .as_str()
                .unwrap()
                .contains("reach")
                || unreachable["result"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("timed out")
        );
    }

    #[test]
    fn gateway_models_fetch_reads_gemini_and_saved_gateway_keys() {
        let home = tempfile::tempdir().unwrap();
        let (endpoint, handle) = mock_http(
            200,
            &[],
            r#"{"models":[{"name":"models/gemini-4"},{"name":"models/gemini-4"},{"name":"models/gemini-5"}]}"#,
        );
        let response = gateway_models_fetch(
            home.path(),
            json!(1),
            &json!({"args": {
                "provider": "antigravity",
                "source": "third-party",
                "key": "sk-gemini",
                "endpoint": endpoint,
            }}),
        );
        let (request, _) = handle.join().unwrap();
        assert!(request.starts_with("GET /v1/models "), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("x-goog-api-key: sk-gemini"),
            "{request}"
        );
        assert_eq!(response["result"]["ok"], true, "{response}");
        assert_eq!(
            response["result"]["models"],
            json!(["models/gemini-4", "models/gemini-5"])
        );

        let store = BatonStore::memory().unwrap();
        let (endpoint, handle) = mock_http(200, &[], r#"{"data":[{"id":"saved-model"}]}"#);
        let saved = auth_save_with_keychain(
            home.path(),
            &store,
            None,
            "grant-saved",
            json!(2),
            &json!({"args": {
                "provider": "codex",
                "profile": "work",
                "source": "third-party",
                "key": "sk-saved-probe",
                "endpoint": endpoint,
            }}),
            None,
        );
        assert_eq!(saved["ok"], true, "{saved}");
        let tested = auth_test(
            home.path(),
            json!(3),
            &json!({"args": {
                "provider": "codex",
                "profile": "work",
                "use_saved_key": true,
            }}),
        );
        let (request, _) = handle.join().unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("bearer sk-saved-probe"),
            "{request}"
        );
        assert_eq!(tested["result"]["ok"], true, "{tested}");
        assert_eq!(tested["result"]["models"], json!(["saved-model"]));
    }

    #[test]
    fn auth_test_validates_cloud_recipes_and_local_only_harnesses() {
        let home = tempfile::tempdir().unwrap();
        let cursor = auth_test(
            home.path(),
            json!(1),
            &json!({"args": {
                "provider": "cursor",
                "source": "direct",
                "key": "cursor-key",
            }}),
        );
        assert_eq!(cursor["result"]["ok"], true, "{cursor}");
        assert!(cursor["result"]["message"]
            .as_str()
            .unwrap()
            .contains("format"));

        let vertex = auth_test(
            home.path(),
            json!(2),
            &json!({"args": {
                "provider": "claude",
                "source": "vertex",
                "project_id": "demo-project",
            }}),
        );
        assert_eq!(vertex["result"]["ok"], false, "{vertex}");
        let missing_adc = probe_vertex_with_adc(
            &AuthProbeTarget {
                provider: ProviderId::Claude,
                source: ApiSource::Vertex,
                key: None,
                endpoint: None,
                region: Some("us-east5".into()),
                aws_profile: None,
                project_id: Some("demo-project".into()),
                credentials_file: None,
            },
            false,
            false,
        );
        assert!(!missing_adc.ok);
        assert!(missing_adc.message.contains("sign-in was not found"));
        let credentials = home.path().join("service-account.json");
        std::fs::write(&credentials, "{}").unwrap();
        let vertex_with_file = auth_test(
            home.path(),
            json!(3),
            &json!({"args": {
                "provider": "claude",
                "source": "vertex",
                "project_id": "demo-project",
                "region": "us-east5",
                "credentials_file": credentials,
            }}),
        );
        assert_eq!(vertex_with_file["result"]["ok"], true, "{vertex_with_file}");

        let bedrock = auth_test(
            home.path(),
            json!(4),
            &json!({"args": {
                "provider": "claude",
                "source": "bedrock",
            }}),
        );
        assert_eq!(bedrock["result"]["ok"], false, "{bedrock}");
        assert!(bedrock["result"]["message"]
            .as_str()
            .unwrap()
            .contains("region"));
    }

    #[test]
    fn auth_save_migrates_an_inline_key_when_keeping_it() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"mode":"api","api_key":"inline-old-key","apiKeyEnv":"BATON_TEST_OLD_CODEX"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let response = auth_save_with_keychain(
            home.path(),
            &store,
            None,
            "grant-migrate",
            json!(1),
            &json!({"args": {
                "provider": "codex",
                "source": "vercel",
                "endpoint": "https://ai-gateway.vercel.sh/v1",
                "keep_existing_key": true,
            }}),
            None,
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["storage"], "env-file");
        let raw = std::fs::read_to_string(home.path().join("config.json")).unwrap();
        assert!(!raw.contains("inline-old-key"), "{raw}");
        let file = config::load_config_file(home.path()).unwrap();
        let entry = &file.providers["codex"];
        assert!(entry.api_key.is_none());
        assert_eq!(entry.api_key_env.as_deref(), Some("OPENAI_API_KEY"));
        let env_path = env_file::expand(home.path(), "~/secrets.env").unwrap();
        assert_eq!(
            env_file::read_key(&env_path, "OPENAI_API_KEY")
                .unwrap()
                .as_deref(),
            Some("inline-old-key")
        );
        let resolved = config::resolve_provider_config_pinned(
            ProviderId::Codex,
            home.path(),
            home.path(),
            None,
            None,
            None,
            None,
        );
        assert_eq!(resolved.api_key.as_deref(), Some("inline-old-key"));
        assert_eq!(resolved.api_source, Some(ApiSource::Vercel));
    }

    struct OnboardingTestBackend {
        executable: Option<PathBuf>,
        outcome: crate::onboarding::StepOutcome,
        wait_for_cancel: bool,
    }

    impl crate::onboarding::OnboardingBackend for OnboardingTestBackend {
        fn platform(&self) -> crate::onboarding::InstallPlatform {
            crate::onboarding::InstallPlatform::host()
        }

        fn arch(&self) -> &'static str {
            std::env::consts::ARCH
        }

        fn find_executable(&self, _name: &str) -> Option<PathBuf> {
            self.executable.clone()
        }

        fn find_tool(&self, _name: &str) -> Option<PathBuf> {
            Some(PathBuf::from("tool"))
        }

        fn probe_version(&self, _executable: &Path) -> Option<String> {
            Some("1.2.3".to_string())
        }

        fn run_login(
            &self,
            _provider: ProviderId,
            _home: &Path,
            cancel: &std::sync::atomic::AtomicBool,
            _timeout: Duration,
            _on_line: &mut dyn FnMut(&str),
        ) -> crate::onboarding::StepOutcome {
            if self.wait_for_cancel {
                while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return crate::onboarding::StepOutcome::Cancelled;
            }
            self.outcome.clone()
        }

        fn run_action(
            &self,
            _action: &crate::onboarding::InstallAction,
            _work_dir: &Path,
            _cancel: &std::sync::atomic::AtomicBool,
            _timeout: Duration,
            _on_line: &mut dyn FnMut(&str),
        ) -> crate::onboarding::StepOutcome {
            self.outcome.clone()
        }
    }

    fn onboarding_job_record(
        kind: crate::onboarding::JobKind,
        provider: ProviderId,
        profile: Option<&str>,
        state: crate::onboarding::JobState,
    ) -> crate::onboarding::JobRecord {
        let finished = state.is_terminal();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        crate::onboarding::JobRecord {
            snapshot: crate::onboarding::JobSnapshot {
                id: format!("job-{}", uuid::Uuid::new_v4()),
                kind,
                provider,
                profile: profile.map(str::to_string),
                state,
                started_at: now,
                finished_at: finished.then_some(now),
                oauth_url: Some("https://example.test/oauth?code=SECRET-OAUTH".to_string()),
                device_code: Some("ABCD-EFGH".to_string()),
                message: "done".to_string(),
                hint: String::new(),
                exit_code: finished.then_some(0),
                lines: vec!["installer output SECRET-LINE".to_string()],
                steps: Vec::new(),
                step_index: 0,
                installed: (kind == crate::onboarding::JobKind::Install)
                    .then_some(state == crate::onboarding::JobState::Succeeded),
                path: None,
                version: None,
                output_bytes: 0,
            },
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            finalized: false,
            finalizing: false,
            grant_id: "grant-onboarding".to_string(),
            environment: "test".to_string(),
        }
    }

    #[test]
    fn login_status_clears_sign_out_and_records_one_audit_row() {
        let store = BatonStore::memory().unwrap();
        store
            .mark_profile_signed_out(ProviderId::Codex, "work")
            .unwrap();
        let record = onboarding_job_record(
            crate::onboarding::JobKind::Login,
            ProviderId::Codex,
            Some("work"),
            crate::onboarding::JobState::Succeeded,
        );
        let job_id = record.snapshot.id.clone();
        crate::onboarding::with_registry(|registry| registry.insert(record));

        let response = auth_login_status(&store, json!(1), &json!({"args": {"job_id": job_id}}));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["state"], "succeeded");
        assert_eq!(response["result"]["provider"], "codex");
        assert_eq!(response["result"]["profile"], "work");
        assert_eq!(
            response["result"]["oauth_url"],
            "https://example.test/oauth?code=SECRET-OAUTH"
        );
        assert!(store.list_profile_sign_outs().unwrap().is_empty());
        let events = store.list_audit_events(10).unwrap();
        let login_rows: Vec<_> = events
            .iter()
            .filter(|event| event.action == "harness.login")
            .collect();
        assert_eq!(login_rows.len(), 1, "{events:?}");
        assert_eq!(login_rows[0].target.as_deref(), Some("codex"));
        assert_eq!(login_rows[0].scope, "settings");
        assert_eq!(login_rows[0].actor, "grant-onboarding");
        assert_eq!(login_rows[0].result, "ok");
        assert_eq!(
            login_rows[0].payload_digest,
            crate::audit::payload_digest(&json!({
                "provider": "codex",
                "profile": "work",
            }))
            .unwrap()
        );

        let again = auth_login_status(&store, json!(2), &json!({"args": {"job_id": job_id}}));
        assert_eq!(again["ok"], true, "{again}");
        assert_eq!(
            store
                .list_audit_events(10)
                .unwrap()
                .iter()
                .filter(|event| event.action == "harness.login")
                .count(),
            1
        );
    }

    #[test]
    fn login_cancel_sticks_and_failed_login_is_not_audited() {
        let store = BatonStore::memory().unwrap();
        let record = onboarding_job_record(
            crate::onboarding::JobKind::Login,
            ProviderId::Claude,
            Some("default"),
            crate::onboarding::JobState::Running,
        );
        let job_id = record.snapshot.id.clone();
        crate::onboarding::with_registry(|registry| registry.insert(record));

        let cancelled = auth_login_cancel(&store, json!(1), &json!({"args": {"job_id": job_id}}));
        assert_eq!(cancelled["ok"], true, "{cancelled}");
        assert_eq!(cancelled["result"]["state"], "cancelled");

        let status = auth_login_status(&store, json!(2), &json!({"args": {"job_id": job_id}}));
        assert_eq!(status["result"]["state"], "cancelled");
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .all(|event| event.action != "harness.login"));

        let failed = onboarding_job_record(
            crate::onboarding::JobKind::Login,
            ProviderId::Claude,
            Some("default"),
            crate::onboarding::JobState::Failed,
        );
        let failed_id = failed.snapshot.id.clone();
        crate::onboarding::with_registry(|registry| registry.insert(failed));
        let status = auth_login_status(&store, json!(3), &json!({"args": {"job_id": failed_id}}));
        assert_eq!(status["result"]["state"], "failed");
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .all(|event| event.action != "harness.login"));

        let missing = auth_login_status(
            &store,
            json!(4),
            &json!({"args": {"job_id": "job-missing"}}),
        );
        assert_eq!(missing["error"]["code"], "not_found");
    }

    #[test]
    fn install_status_records_terminal_audit_without_output_lines() {
        let store = BatonStore::memory().unwrap();
        let mut record = onboarding_job_record(
            crate::onboarding::JobKind::Install,
            ProviderId::Grok,
            None,
            crate::onboarding::JobState::Succeeded,
        );
        record.snapshot.path = Some("/home/user/.grok/bin/grok".to_string());
        record.snapshot.version = Some("1.2.3".to_string());
        let job_id = record.snapshot.id.clone();
        crate::onboarding::with_registry(|registry| registry.insert(record));

        let response =
            harness_install_status(&store, json!(1), &json!({"args": {"job_id": job_id}}));
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["state"], "succeeded");
        assert_eq!(response["result"]["installed"], true);
        assert_eq!(response["result"]["path"], "/home/user/.grok/bin/grok");

        let events = store.list_audit_events(10).unwrap();
        let row = events
            .iter()
            .find(|event| event.action == "harness.install")
            .unwrap_or_else(|| panic!("install audit row missing: {events:?}"));
        assert_eq!(row.target.as_deref(), Some("grok"));
        assert_eq!(row.scope, "operate");
        assert_eq!(row.result, "succeeded");
        assert_eq!(row.actor, "grant-onboarding");
        assert_eq!(
            row.payload_digest,
            crate::audit::payload_digest(&json!({
                "provider": "grok",
                "state": "succeeded",
                "path": "/home/user/.grok/bin/grok",
                "version": "1.2.3",
            }))
            .unwrap()
        );

        let again = harness_install_status(&store, json!(2), &json!({"args": {"job_id": job_id}}));
        assert_eq!(again["ok"], true);
        assert_eq!(
            store
                .list_audit_events(10)
                .unwrap()
                .iter()
                .filter(|event| event.action == "harness.install")
                .count(),
            1
        );
    }

    #[test]
    fn harness_install_plan_is_structured_and_install_accepts_only_harness_names() {
        let plan = harness_install_plan(json!(1), &json!({"args": {"provider": "claude"}}));
        assert_eq!(plan["ok"], true, "{plan}");
        assert_eq!(plan["result"]["provider"], "claude");
        assert_eq!(plan["result"]["binary"], "claude");
        assert!(plan["result"]["os"].is_string());
        assert!(plan["result"]["prerequisites"].is_array());
        assert!(plan["result"]["steps"].is_array());
        assert_eq!(plan["result"]["supported"], true);

        let missing = harness_install_plan(json!(2), &json!({"args": {}}));
        assert_eq!(missing["error"]["code"], "malformed_line");

        let store = BatonStore::memory().unwrap();
        let arbitrary = harness_install(
            &store,
            None,
            "grant",
            json!(3),
            &json!({"args": {"provider": "claude", "command": "echo hi"}}),
        );
        assert_eq!(arbitrary["error"]["code"], "malformed_line");
        let no_provider = harness_install(&store, None, "grant", json!(4), &json!({"args": {}}));
        assert_eq!(no_provider["error"]["code"], "malformed_line");
    }

    #[test]
    fn login_handler_reuses_and_cancels_jobs_and_marks_subscription_on_success() {
        let home = tempfile::tempdir().unwrap();
        let store = BatonStore::memory().unwrap();

        let missing_backend = std::sync::Arc::new(OnboardingTestBackend {
            executable: None,
            outcome: crate::onboarding::StepOutcome::Cancelled,
            wait_for_cancel: false,
        });
        let missing = auth_login_with_backend(
            home.path(),
            &store,
            None,
            "grant-login",
            json!(0),
            &json!({"args": {"provider": "cursor"}}),
            missing_backend,
        );
        assert_eq!(missing["error"]["code"], "not_installed", "{missing}");

        let pending_backend = std::sync::Arc::new(OnboardingTestBackend {
            executable: Some(PathBuf::from("/fake/codex")),
            outcome: crate::onboarding::StepOutcome::Exited {
                code: Some(0),
                success: true,
            },
            wait_for_cancel: true,
        });
        let first = auth_login_with_backend(
            home.path(),
            &store,
            None,
            "grant-login",
            json!(1),
            &json!({"args": {"provider": "codex", "profile": "desk"}}),
            pending_backend.clone(),
        );
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["result"]["state"], "running");
        assert_eq!(first["result"]["reused"], false);
        let first_id = first["result"]["job_id"].as_str().unwrap().to_string();

        let second = auth_login_with_backend(
            home.path(),
            &store,
            None,
            "grant-login",
            json!(2),
            &json!({"args": {"provider": "codex", "profile": "desk"}}),
            pending_backend,
        );
        assert_eq!(second["ok"], true, "{second}");
        assert_eq!(second["result"]["job_id"], first_id.as_str());
        assert_eq!(second["result"]["reused"], true);

        let cancelled = auth_login_cancel(&store, json!(3), &json!({"args": {"job_id": first_id}}));
        assert_eq!(cancelled["ok"], true, "{cancelled}");
        assert_eq!(cancelled["result"]["state"], "cancelled");

        let success_backend = std::sync::Arc::new(OnboardingTestBackend {
            executable: Some(PathBuf::from("/fake/codex")),
            outcome: crate::onboarding::StepOutcome::Exited {
                code: Some(0),
                success: true,
            },
            wait_for_cancel: false,
        });
        let third = auth_login_with_backend(
            home.path(),
            &store,
            None,
            "grant-login",
            json!(4),
            &json!({"args": {"provider": "codex", "profile": "desk"}}),
            success_backend,
        );
        assert_eq!(third["ok"], true, "{third}");
        let job_id = third["result"]["job_id"].as_str().unwrap().to_string();
        assert_ne!(job_id, first_id);

        let mut state = String::new();
        for _ in 0..200 {
            let status = auth_login_status(&store, json!(5), &json!({"args": {"job_id": job_id}}));
            state = status["result"]["state"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if state != "running" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state, "succeeded");
        let file = config::load_config_file(home.path()).unwrap();
        assert_eq!(
            file.profiles["codex"]["desk"].mode,
            Some(config::AuthMode::Subscription)
        );
        assert!(store
            .list_audit_events(10)
            .unwrap()
            .iter()
            .any(|event| event.action == "harness.login"));
    }

    #[test]
    fn install_handler_returns_installed_snapshot_without_running_installers() {
        let store = BatonStore::memory().unwrap();
        let backend = std::sync::Arc::new(OnboardingTestBackend {
            executable: Some(PathBuf::from("/fake/codex")),
            outcome: crate::onboarding::StepOutcome::Exited {
                code: Some(0),
                success: true,
            },
            wait_for_cancel: false,
        });
        let response = harness_install_with_backend(
            &store,
            None,
            "grant-install",
            json!(1),
            &json!({"args": {"provider": "codex"}}),
            backend,
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["state"], "succeeded");
        assert_eq!(response["result"]["reused"], false);
        assert_eq!(response["result"]["installed"], true);
        assert_eq!(response["result"]["path"], "/fake/codex");
        assert_eq!(response["result"]["version"], "1.2.3");
    }
}
