//! Read-only harness, model, and effort catalogs for remote clients.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use crate::config;
use crate::models;
use crate::store::BatonStore;
use crate::types::{ProviderId, ProviderKey};

pub(crate) fn provider_label(provider: ProviderId) -> &'static str {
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
                "installed": crate::doctor::find_executable(provider.binary_name()).is_some(),
                "profile": auth.profile.as_deref().unwrap_or("default"),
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
                "installed": crate::doctor::find_executable(&agent.command).is_some(),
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
    profiles_with_codex_home(home, cwd, &crate::paths::codex_global_home(), store)
}

/// [`profiles`] with an explicit Codex home, so tests do not observe the
/// developer's own native Codex profiles and model cache.
pub fn profiles_with_codex_home(
    home: &Path,
    cwd: &Path,
    codex_home: &Path,
    store: &BatonStore,
) -> Value {
    let file = config::load_config_file(home).unwrap_or_default();
    let sign_outs = store.list_profile_sign_outs().unwrap_or_default();
    let cooldown_rows = store.list_profile_cooldowns().unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let providers = ProviderId::all()
        .iter()
        .map(|provider| {
            let active = config::active_profile_name(&file, *provider);
            let active_name = active.clone().unwrap_or_else(|| "default".to_string());
            let cooldowns = crate::profile_cooldown::active_with_config(
                &cooldown_rows,
                *provider,
                now,
                &file,
                codex_home,
            );
            let signed_out = crate::profile_cooldown::sign_out_keys_with_config(
                &sign_outs,
                *provider,
                &file,
                codex_home,
            );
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
                        Some(codex_home),
                        None,
                        Some(pin),
                    );
                    let key = crate::profile_cooldown::key(&name);
                    let signed_out = signed_out.contains(key);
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
                        "codex_profile": config::display_codex_profile(auth.codex_profile.as_deref()),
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
    models_for_profile_with_codex_home(home, cwd, None, provider, None)
}

pub fn models_for_profile(
    home: &Path,
    cwd: &Path,
    provider: ProviderId,
    profile: Option<&str>,
) -> Value {
    models_for_profile_with_codex_home(home, cwd, None, provider, profile)
}

/// [`models`] with an explicit Codex home for tests.
pub fn models_with_codex_home(
    home: &Path,
    cwd: &Path,
    codex_home: Option<&Path>,
    provider: ProviderId,
) -> Value {
    models_for_profile_with_codex_home(home, cwd, codex_home, provider, None)
}

/// [`models_for_profile`] with an explicit Codex home for tests.
pub fn models_for_profile_with_codex_home(
    home: &Path,
    cwd: &Path,
    codex_home: Option<&Path>,
    provider: ProviderId,
    profile: Option<&str>,
) -> Value {
    let auth = match profile {
        Some(requested) => {
            let pin = if requested == "default" { "" } else { requested };
            config::resolve_provider_config_pinned(
                provider,
                home,
                cwd,
                None,
                codex_home,
                None,
                Some(pin),
            )
        }
        None => config::resolve_provider_config(provider, home, cwd, None, codex_home, None),
    };
    let cached = models::read_cached_catalog_tagged(
        home,
        provider,
        auth.profile.as_deref(),
        auth.model_cache_tag(),
    );
    let mut model_efforts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let profile_catalog = if provider == ProviderId::Codex {
        let effective_codex_home = codex_home
            .map(Path::to_path_buf)
            .unwrap_or_else(crate::paths::codex_global_home);
        config::codex_model_catalog_path(&effective_codex_home, auth.codex_profile.as_deref())
            .map(|path| models::read_codex_model_catalog(&path))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let listed = if !profile_catalog.is_empty() {
        let mut names = Vec::with_capacity(profile_catalog.len() + cached.len() + 1);
        for listing in profile_catalog {
            if !listing.efforts.is_empty() {
                model_efforts.insert(
                    listing.id.clone(),
                    models::model_effort_choices(provider, &listing.efforts),
                );
            }
            if !names.iter().any(|existing| existing == &listing.id) {
                names.push(listing.id);
            }
        }
        for model in cached {
            if !names.iter().any(|existing| existing == &model) {
                names.push(model);
            }
        }
        if !auth.model.trim().is_empty() && !names.iter().any(|existing| existing == &auth.model) {
            names.insert(0, auth.model.clone());
        }
        names
    } else {
        models::merge_catalogs(provider, Vec::new(), &cached)
    };
    json!({
        "provider": provider.as_str(),
        "profile": auth.profile.as_deref().unwrap_or("default"),
        "current": auth.model,
        "models": listed,
        "model_efforts": model_efforts,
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
            assert!(row["installed"].is_boolean());
            assert!(row["auth"]["description"].is_string());
            assert!(row["effort"]["values"].is_array());
        }
        let codex = rows.iter().find(|row| row["id"] == "codex").unwrap();
        assert!(codex["effort"]["values"]
            .as_array()
            .unwrap()
            .contains(&json!("persistent")));
        let opencode = rows.iter().find(|row| row["id"] == "opencode").unwrap();
        assert_eq!(opencode["effort"]["supported"], true);
        assert_eq!(opencode["effort"]["kind"], "variant");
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
    fn profiles_report_the_codex_profile_model_description_and_live_state() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model = \"gpt-6.4\"\nmodel_provider = \"litellm\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{
                "activeProfiles": {"codex": "work"},
                "profiles": {
                    "codex": {
                        "work": {"mode": "subscription", "codexProfile": "litellm-ergo"},
                        "bad": {"mode": "subscription", "codexProfile": "bad\nname"}
                    }
                }
            }"#,
        )
        .unwrap();
        let args = config::codex_profile_args(codex_home.path(), "litellm-ergo").unwrap();
        let digest = config::codex_profile_digest(&args);
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown_for(
                ProviderId::Codex,
                "work",
                Some("0123456789abcdef"),
                "2099-01-01T00:00:00Z",
            )
            .unwrap();
        store
            .mark_profile_signed_out_for(ProviderId::Codex, "work", Some(&digest))
            .unwrap();

        let value = profiles_with_codex_home(home.path(), home.path(), codex_home.path(), &store);
        let codex = value["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|provider| provider["id"] == "codex")
            .unwrap();
        let work = codex["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|profile| profile["name"] == "work")
            .unwrap();
        assert_eq!(work["codex_profile"], "litellm-ergo");
        assert_eq!(work["model"], "gpt-6.4");
        assert_eq!(
            work["description"],
            "subscription (harness login) [profile work] (codex: litellm-ergo)"
        );
        assert_eq!(
            work["status"], "signed_out",
            "a matching sign-out still applies"
        );
        assert!(
            work["cooldown_until"].is_null(),
            "a cooldown from another native profile is stale"
        );

        let bad = codex["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|profile| profile["name"] == "bad")
            .unwrap();
        assert!(bad["codex_profile"].is_null());
        assert!(!bad["description"].as_str().unwrap().contains("codex:"));
    }

    #[test]
    fn models_use_the_codex_profile_cache_tag() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model = \"gpt-6.4\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"litellm-ergo"}}"#,
        )
        .unwrap();
        let digest = config::codex_profile_digest(
            &config::codex_profile_args(codex_home.path(), "litellm-ergo").unwrap(),
        );
        models::write_cached_catalog_tagged(
            home.path(),
            ProviderId::Codex,
            None,
            Some(&digest),
            &["gpt-6.4".to_string()],
        )
        .unwrap();
        let value = models_with_codex_home(
            home.path(),
            home.path(),
            Some(codex_home.path()),
            ProviderId::Codex,
        );
        assert!(value["models"]
            .as_array()
            .unwrap()
            .contains(&json!("gpt-6.4")));
        assert_eq!(value["current"], "gpt-6.4");

        models::write_cached_catalog_tagged(
            home.path(),
            ProviderId::Codex,
            None,
            Some("0123456789abcdef"),
            &["other-model".to_string()],
        )
        .unwrap();
        let value = models_with_codex_home(
            home.path(),
            home.path(),
            Some(codex_home.path()),
            ProviderId::Codex,
        );
        assert!(!value["models"]
            .as_array()
            .unwrap()
            .contains(&json!("other-model")));
    }

    #[test]
    fn the_model_catalog_carries_the_current_model() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        let value = models_with_codex_home(
            home.path(),
            home.path(),
            Some(codex_home.path()),
            ProviderId::Codex,
        );
        assert!(value["current"].is_string());
        let default = models::default_model(ProviderId::Codex);
        assert!(value["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model == default));
    }

    #[test]
    fn models_for_profile_loads_codex_model_catalog_json_and_per_model_efforts() {
        let home = tempfile::tempdir().unwrap();
        let codex_home = tempfile::tempdir().unwrap();
        std::fs::write(
            codex_home.path().join("litellm-model-catalog.json"),
            r#"{
                "models": [
                    {
                        "slug": "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                        "supported_reasoning_levels": [
                            {"effort": "low"},
                            {"effort": "high"},
                            {"effort": "max"}
                        ]
                    },
                    {
                        "slug": "sample/Amazon-FMR/Ergo",
                        "supported_reasoning_levels": [
                            {"effort": "low"},
                            {"effort": "medium"}
                        ]
                    }
                ]
            }"#,
        )
        .unwrap();
        std::fs::write(
            codex_home.path().join("litellm-ergo.config.toml"),
            "model = \"sample/deepseek-ai/DeepSeek-V4.1-Flash-1017\"\nmodel_provider = \"litellm\"\nmodel_catalog_json = \"litellm-model-catalog.json\"\n",
        )
        .unwrap();
        std::fs::write(
            codex_home.path().join("config.toml"),
            "model = \"gpt-6.1-sol\"\n",
        )
        .unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{
                "activeProfiles": {"codex": "default"},
                "profiles": {
                    "codex": {
                        "litellm-ergo": {"mode": "api", "codexProfile": "litellm-ergo"}
                    }
                }
            }"#,
        )
        .unwrap();

        let ergo = models_for_profile_with_codex_home(
            home.path(),
            home.path(),
            Some(codex_home.path()),
            ProviderId::Codex,
            Some("litellm-ergo"),
        );
        assert_eq!(ergo["profile"], "litellm-ergo");
        assert_eq!(
            ergo["current"],
            "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017"
        );
        assert_eq!(
            ergo["models"],
            json!([
                "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                "sample/Amazon-FMR/Ergo"
            ])
        );
        assert_eq!(
            ergo["model_efforts"]["sample/deepseek-ai/DeepSeek-V4.1-Flash-1017"],
            json!(["default", "low", "high", "max"])
        );
        assert_eq!(
            ergo["model_efforts"]["sample/Amazon-FMR/Ergo"],
            json!(["default", "low", "medium"])
        );

        let default = models_for_profile_with_codex_home(
            home.path(),
            home.path(),
            Some(codex_home.path()),
            ProviderId::Codex,
            Some("default"),
        );
        assert_eq!(default["profile"], "default");
        assert_eq!(default["current"], "gpt-6.1-sol");
        assert!(default["models"]
            .as_array()
            .unwrap()
            .contains(&json!("gpt-6.3-astra")));
        assert!(!default["models"]
            .as_array()
            .unwrap()
            .contains(&json!("sample/Amazon-FMR/Ergo")));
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
        assert_eq!(efforts(ProviderId::OpenCode)["effort"]["supported"], true);
        assert_eq!(efforts(ProviderId::OpenCode)["effort"]["kind"], "variant");
        assert!(efforts(ProviderId::OpenCode)["effort"]["values"]
            .as_array()
            .unwrap()
            .contains(&json!("minimal")));
    }
}
