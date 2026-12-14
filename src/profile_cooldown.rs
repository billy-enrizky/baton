//! Cooling profile selection shared by the TUI and the CLI.
//!
//! A reached usage window records a cooldown for the profile that hit it. New
//! work advances to the first profile that is not cooling, so a spent window
//! does not fail the next thread. Threads that already ran under a profile
//! keep their pin: the limit belongs to that account.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;

use crate::config::{self, BatonConfigFile};
use crate::store::{BatonStore, ProfileCooldownRow};
use crate::types::ProviderId;

/// What `advance` did with the global profile choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advance {
    /// The active profile has no cooldown, so the choice stayed.
    NotCooling,
    /// The active profile was cooling and the choice moved.
    Moved { from: String, to: String },
    /// Every profile is cooling; the choice stayed and work will hit a limit.
    AllCooling { active: String },
}

/// The cooldown key for a profile name. The provider entry is stored as an
/// empty key because `default` names the provider entry, not a named profile.
pub fn key(name: &str) -> &str {
    if name == "default" {
        ""
    } else {
        name
    }
}

/// Cooldowns for one provider that have not reset yet, keyed by [`key`] with
/// the reset instant in epoch seconds.
pub fn active(rows: &[ProfileCooldownRow], provider: ProviderId, now: i64) -> HashMap<String, i64> {
    rows.iter()
        .filter(|row| row.provider == provider)
        .filter_map(|row| {
            chrono::DateTime::parse_from_rfc3339(&row.until)
                .ok()
                .map(|until| until.timestamp())
                .filter(|until| *until > now)
                .map(|until| (row.profile.clone(), until))
        })
        .collect()
}

/// Rows a picker or a CLI choice offers: the provider entry first, then the
/// named profiles in config order.
pub fn rows(file: &BatonConfigFile, provider: ProviderId) -> Vec<String> {
    let mut rows = vec!["default".to_string()];
    rows.extend(config::profile_names(file, provider));
    rows
}

/// The first row that is not cooling. Named profiles come before the provider
/// entry so the default account is the last resort.
pub fn first_usable(rows: &[String], cooling: &HashMap<String, i64>) -> Option<usize> {
    rows.iter()
        .enumerate()
        .skip(1)
        .find(|(_, row)| !cooling.contains_key(key(row)))
        .map(|(index, _)| index)
        .or_else(|| {
            (!cooling.contains_key("") && rows.first().is_some_and(|row| row == "default"))
                .then_some(0)
        })
}

/// Advances the global profile choice for `provider` when the active profile
/// is cooling. The config write is transactional and refuses a malformed file.
pub fn advance(home: &Path, store: &BatonStore, provider: ProviderId) -> Result<Advance> {
    // Decide under the config lease. A profile chosen by another writer after
    // a lock-free read must not be overwritten by a stale replacement.
    let mut transaction = config::ConfigTransaction::begin(home, true)?;
    let cooling = active(
        &store.list_profile_cooldowns()?,
        provider,
        chrono::Utc::now().timestamp(),
    );
    let active_name = config::active_profile_name(transaction.file(), provider);
    let active_key = active_name.as_deref().unwrap_or("");
    if !cooling.contains_key(active_key) {
        return Ok(Advance::NotCooling);
    }
    let active_label = active_name.unwrap_or_else(|| "default".to_string());
    let rows = rows(transaction.file(), provider);
    let Some(next) = first_usable(&rows, &cooling).and_then(|index| rows.get(index).cloned())
    else {
        return Ok(Advance::AllCooling {
            active: active_label,
        });
    };
    let selection = if next == "default" {
        None
    } else {
        Some(next.as_str())
    };
    config::set_active_profile(transaction.file_mut(), provider, selection)?;
    transaction.commit()?;
    Ok(Advance::Moved {
        from: active_label,
        to: next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(seconds: i64) -> String {
        (chrono::Utc::now() + chrono::Duration::seconds(seconds)).to_rfc3339()
    }

    fn cooldown(provider: ProviderId, profile: &str, until: String) -> ProfileCooldownRow {
        ProfileCooldownRow {
            provider,
            profile: profile.to_string(),
            until,
            updated_at: stamp(0),
        }
    }

    #[test]
    fn active_filters_other_providers_and_past_resets() {
        let now = chrono::Utc::now().timestamp();
        let rows = vec![
            cooldown(ProviderId::Codex, "work", stamp(600)),
            cooldown(ProviderId::Codex, "old", stamp(-60)),
            cooldown(ProviderId::Claude, "work", stamp(600)),
            cooldown(ProviderId::Codex, "", stamp(900)),
        ];
        let cooling = active(&rows, ProviderId::Codex, now);
        assert_eq!(cooling.len(), 2);
        assert!(cooling.contains_key("work"));
        assert!(cooling.contains_key(""));
        assert!(!cooling.contains_key("old"));
    }

    #[test]
    fn first_usable_skips_cooling_and_prefers_named_profiles() {
        let rows = vec![
            "default".to_string(),
            "work".to_string(),
            "personal".to_string(),
        ];
        let cooling = HashMap::from([("work".to_string(), 1)]);
        assert_eq!(first_usable(&rows, &cooling), Some(2));
        let cooling = HashMap::from([("".to_string(), 1), ("work".to_string(), 1)]);
        assert_eq!(first_usable(&rows, &cooling), Some(2));
        let cooling = HashMap::from([
            ("".to_string(), 1),
            ("work".to_string(), 1),
            ("personal".to_string(), 1),
        ]);
        assert_eq!(first_usable(&rows, &cooling), None);
    }

    #[test]
    fn advance_moves_past_a_cooling_active_profile() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"personal":{"mode":"subscription"},"work":{"mode":"api","apiKeyEnv":"PROFILE_KEY"}}},"activeProfiles":{"codex":"work"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown(ProviderId::Codex, "work", &stamp(600))
            .unwrap();

        let outcome = advance(home.path(), &store, ProviderId::Codex).unwrap();

        assert_eq!(
            outcome,
            Advance::Moved {
                from: "work".to_string(),
                to: "personal".to_string()
            }
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["activeProfiles"]["codex"], "personal");
    }

    #[test]
    fn advance_keeps_a_profile_without_a_cooldown() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"work":{"mode":"subscription"}}},"activeProfiles":{"codex":"work"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();

        assert_eq!(
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
            Advance::NotCooling
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["activeProfiles"]["codex"], "work");
    }

    #[test]
    fn advance_reports_when_every_profile_is_cooling() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"work":{"mode":"subscription"}}},"activeProfiles":{"codex":"work"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        store
            .set_profile_cooldown(ProviderId::Codex, "work", &stamp(600))
            .unwrap();
        store
            .set_profile_cooldown(ProviderId::Codex, "", &stamp(600))
            .unwrap();

        assert_eq!(
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
            Advance::AllCooling {
                active: "work".to_string()
            }
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["activeProfiles"]["codex"], "work");
    }
}
