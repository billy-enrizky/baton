//! Read-only harness, model, and effort catalogs for remote clients.

use std::path::Path;

use serde_json::{json, Value};

use crate::config;
use crate::models;
use crate::store::BatonStore;
use crate::types::{ProviderId, ProviderKey};

fn provider_label(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Claude => "Claude Code",
        ProviderId::Codex => "Codex",
        ProviderId::Cursor => "Cursor",
        ProviderId::Grok => "Grok",
        ProviderId::OpenCode => "OpenCode",
        ProviderId::Antigravity => "Antigravity",
    }
}

fn auth_json(auth: &config::EffectiveProviderConfig) -> Value {
    let capabilities = models::capabilities(auth.provider);
    json!({
        "mode": auth.mode.as_str(),
        "description": config::describe_auth_with_profile(auth),
        "api_key_present": config::api_credentials_present(auth),
        "api_recipe_ready": config::api_recipe_ready(auth),
        "vendor_login": capabilities.vendor_login,
        "api_key": capabilities.api_key,
        "custom_base_url": capabilities.custom_base_url,
    })
}

fn effort_json(provider: ProviderKey) -> Value {
    json!({
        "supported": provider.supports_effort(),
        "kind": format!("{:?}", provider.effort_kind()).to_ascii_lowercase(),
        "values": crate::types::effort_values(&provider),
    })
}

pub fn harnesses(home: &Path, cwd: &Path) -> Value {
    let resolved = config::resolve_config(home, cwd);
    let mut rows: Vec<Value> = ProviderId::all()
        .iter()
        .map(|provider| {
            let auth = resolved.for_provider(*provider);
            json!({
                "id": provider.as_str(),
                "name": provider_label(*provider),
                "kind": "builtin",
                "binary": provider.binary_name(),
                "model": auth.model,
                "auth": auth_json(auth),
                "effort": effort_json(ProviderKey::from(*provider)),
            })
        })
        .collect();
    if let Ok(agents) = config::configured_agents(home) {
        for (key, agent) in agents {
            rows.push(json!({
                "id": key.as_str(),
                "name": key.as_str(),
                "kind": "configured",
                "binary": agent.command,
                "model": agent.model,
                "auth": {
                    "mode": "agent",
                    "description": "configured ACP agent",
                    "api_key_present": false,
                    "api_recipe_ready": true,
                    "vendor_login": false,
                    "api_key": false,
                    "custom_base_url": false,
                },
                "effort": effort_json(key),
            }));
        }
    }
    json!({ "harnesses": rows })
}

pub fn profiles(home: &Path, cwd: &Path, store: &BatonStore) -> Value {
    let file = config::load_config_file(home).unwrap_or_default();
    let sign_outs = store.list_profile_sign_outs().unwrap_or_default();
    let cooldown_rows = store.list_profile_cooldowns().unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let providers = ProviderId::all()
        .iter()
        .map(|provider| {
            let active = config::active_profile_name(&file, *provider);
            let active_name = active.clone().unwrap_or_else(|| "default".to_string());
            let cooldowns = crate::profile_cooldown::active(&cooldown_rows, *provider, now);
            let mut names = vec!["default".to_string()];
            names.extend(config::profile_names(&file, *provider));
            let profiles = names
                .into_iter()
                .map(|name| {
                    let pin = if name == "default" { "" } else { name.as_str() };
                    let auth = config::resolve_provider_config_pinned(
                        *provider,
                        home,
                        cwd,
                        None,
                        None,
                        None,
                        Some(pin),
                    );
                    let key = crate::profile_cooldown::key(&name);
                    let signed_out = sign_outs
                        .iter()
                        .any(|row| row.provider == *provider && row.profile == key);
                    let cooling = cooldowns.get(key).copied();
                    let status = if signed_out {
                        "signed_out"
                    } else if cooling.is_some() {
                        "cooling"
                    } else {
                        "ready"
                    };
                    json!({
                        "name": name,
                        "active": name == active_name,
                        "status": status,
                        "cooldown_until": cooling,
                        "mode": auth.mode.as_str(),
                        "description": config::describe_auth_with_profile(&auth),
                        "model": auth.model,
                        "api_key_present": config::api_credentials_present(&auth),
                    })
                })
                .collect::<Vec<_>>();
            json!({
                "id": provider.as_str(),
                "name": provider_label(*provider),
                "active": active_name,
                "profiles": profiles,
            })
        })
        .collect::<Vec<_>>();
    json!({ "providers": providers })
}

pub fn models(home: &Path, cwd: &Path, provider: ProviderId) -> Value {
    let resolved = config::resolve_config(home, cwd);
    let auth = resolved.for_provider(provider);
    let cached = models::read_cached_catalog_for(home, provider, auth.profile.as_deref());
    json!({
        "provider": provider.as_str(),
        "current": auth.model,
        "models": models::merge_catalogs(provider, Vec::new(), &cached),
    })
}

pub fn efforts(provider: ProviderId) -> Value {
    json!({
        "provider": provider.as_str(),
        "effort": effort_json(ProviderKey::from(provider)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_harness_is_listed_with_auth_and_effort() {
        let home = tempfile::tempdir().unwrap();
        let value = harnesses(home.path(), home.path());
        let rows = value["harnesses"].as_array().unwrap();
        assert_eq!(rows.len(), ProviderId::all().len());
        for provider in ProviderId::all() {
            let row = rows
                .iter()
                .find(|row| row["id"] == provider.as_str())
                .unwrap();
            assert!(row["auth"]["description"].is_string());
            assert!(row["effort"]["values"].is_array());
        }
        let codex = rows.iter().find(|row| row["id"] == "codex").unwrap();
        assert!(codex["effort"]["values"]
            .as_array()
            .unwrap()
            .contains(&json!("persistent")));
        let opencode = rows.iter().find(|row| row["id"] == "opencode").unwrap();
        assert_eq!(opencode["effort"]["supported"], false);
    }

    #[test]
    fn profiles_list_default_and_named_entries_without_secrets() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{
                "activeProfiles": {"codex": "work"},
                "profiles": {
                    "codex": {
                        "work": {"mode": "subscription"},
                        "personal": {"mode": "api", "apiKey": "profile-secret"}
                    }
                }
            }"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let value = profiles(home.path(), home.path(), &store);
        let codex = value["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|provider| provider["id"] == "codex")
            .unwrap();
        assert_eq!(codex["active"], "work");
        let names = codex["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|profile| profile["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["default", "personal", "work"]);
        assert!(codex["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|profile| profile["name"] == "work" && profile["active"] == true));
        assert!(!serde_json::to_string(&value)
            .unwrap()
            .contains("profile-secret"));
    }

    #[test]
    fn the_model_catalog_carries_the_current_model() {
        let home = tempfile::tempdir().unwrap();
        let value = models(home.path(), home.path(), ProviderId::Codex);
        assert!(value["current"].is_string());
        let default = models::default_model(ProviderId::Codex);
        assert!(value["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model == default));
    }

    #[test]
    fn effort_values_follow_the_provider() {
        assert!(efforts(ProviderId::Codex)["effort"]["values"]
            .as_array()
            .unwrap()
            .contains(&json!("persistent")));
        assert!(!efforts(ProviderId::Cursor)["effort"]["values"]
            .as_array()
            .unwrap()
            .contains(&json!("persistent")));
        assert_eq!(efforts(ProviderId::OpenCode)["effort"]["supported"], false);
    }
}
