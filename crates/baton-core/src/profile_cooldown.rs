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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveReason {
    Cooling,
    SignedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advance {
    /// The active profile is cooling-free and signed in, so the choice stayed.
    NotNeeded,
    /// The active profile was unusable and the choice moved.
    Moved {
        from: String,
        to: String,
        reason: MoveReason,
    },
    /// Every profile is cooling or signed out; the choice stayed and work will
    /// hit a limit or a sign-in failure.
    AllUnusable { active: String },
}

/// Errors that mean the harness rejected the stored credential, not a rate
/// limit, a network failure, or a missing binary. The match is deliberately
/// narrow so a timeout never marks a healthy profile signed out.
pub fn is_sign_out_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "not logged in",
        "not signed in",
        "please log in",
        "please sign in",
        "sign in again",
        "signed out",
        "authentication failed",
        "authentication error",
        "unauthorized",
        "invalid api key",
        "invalid x-api-key",
        "invalid api-key",
        "http 401",
        "status 401",
        "401 unauthorized",
        "credential",
        "auth token",
    ]
    .iter()
    .any(|marker| error.contains(marker))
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
pub fn first_usable(
    rows: &[String],
    unusable: &std::collections::HashSet<String>,
) -> Option<usize> {
    rows.iter()
        .enumerate()
        .skip(1)
        .find(|(_, row)| !unusable.contains(key(row)))
        .map(|(index, _)| index)
        .or_else(|| {
            (!unusable.contains("") && rows.first().is_some_and(|row| row == "default"))
                .then_some(0)
        })
}

/// Advances the global profile choice for `provider` when the active profile
/// is cooling. The config write is transactional and refuses a malformed file.
pub fn advance(
    home: &Path,
    store: &BatonStore,
    provider: ProviderId,
    signed_out: &std::collections::HashSet<String>,
) -> Result<Advance> {
    // Decide under the config lease. A profile chosen by another writer after
    // a lock-free read must not be overwritten by a stale replacement.
    let mut transaction = config::ConfigTransaction::begin(home, true)?;
    let cooling = active(
        &store.list_profile_cooldowns()?,
        provider,
        chrono::Utc::now().timestamp(),
    );
    let mut unusable: std::collections::HashSet<String> = cooling.keys().cloned().collect();
    unusable.extend(signed_out.iter().cloned());
    let active_name = config::active_profile_name(transaction.file(), provider);
    let active_key = active_name.as_deref().unwrap_or("");
    if !unusable.contains(active_key) {
        return Ok(Advance::NotNeeded);
    }
    let reason = if signed_out.contains(active_key) {
        MoveReason::SignedOut
    } else {
        MoveReason::Cooling
    };
    let active_label = active_name.unwrap_or_else(|| "default".to_string());
    let rows = rows(transaction.file(), provider);
    let Some(next) = first_usable(&rows, &unusable).and_then(|index| rows.get(index).cloned())
    else {
        return Ok(Advance::AllUnusable {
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
        reason,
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
        let unusable = std::collections::HashSet::from(["work".to_string()]);
        assert_eq!(first_usable(&rows, &unusable), Some(2));
        let unusable = std::collections::HashSet::from(["".to_string(), "work".to_string()]);
        assert_eq!(first_usable(&rows, &unusable), Some(2));
        let unusable = std::collections::HashSet::from([
            "".to_string(),
            "work".to_string(),
            "personal".to_string(),
        ]);
        assert_eq!(first_usable(&rows, &unusable), None);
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

        let outcome = advance(
            home.path(),
            &store,
            ProviderId::Codex,
            &std::collections::HashSet::new(),
        )
        .unwrap();

        assert_eq!(
            outcome,
            Advance::Moved {
                from: "work".to_string(),
                to: "personal".to_string(),
                reason: MoveReason::Cooling,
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
            advance(
                home.path(),
                &store,
                ProviderId::Codex,
                &std::collections::HashSet::new()
            )
            .unwrap(),
            Advance::NotNeeded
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
            advance(
                home.path(),
                &store,
                ProviderId::Codex,
                &std::collections::HashSet::new()
            )
            .unwrap(),
            Advance::AllUnusable {
                active: "work".to_string()
            }
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["activeProfiles"]["codex"], "work");
    }

    #[test]
    fn advance_moves_past_a_signed_out_active_profile() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"personal":{"mode":"subscription"},"work":{"mode":"api","apiKeyEnv":"PROFILE_KEY"}}},"activeProfiles":{"codex":"work"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let signed_out = std::collections::HashSet::from(["work".to_string()]);

        let outcome = advance(home.path(), &store, ProviderId::Codex, &signed_out).unwrap();
        assert_eq!(
            outcome,
            Advance::Moved {
                from: "work".to_string(),
                to: "personal".to_string(),
                reason: MoveReason::SignedOut,
            }
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["activeProfiles"]["codex"], "personal");
    }

    #[test]
    fn advance_reports_when_every_profile_is_signed_out() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"work":{"mode":"subscription"}}},"activeProfiles":{"codex":"work"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let signed_out = std::collections::HashSet::from(["".to_string(), "work".to_string()]);
        assert_eq!(
            advance(home.path(), &store, ProviderId::Codex, &signed_out).unwrap(),
            Advance::AllUnusable {
                active: "work".to_string()
            }
        );
    }

    #[test]
    fn sign_out_errors_are_narrow() {
        for error in [
            "not logged in",
            "Please sign in again",
            "401 Unauthorized",
            "invalid API key",
            "authentication failed",
        ] {
            assert!(is_sign_out_error(error), "{error}");
        }
        for error in [
            "rate limit reached",
            "request timed out",
            "connection reset",
            "binary not found",
            "model not supported",
        ] {
            assert!(!is_sign_out_error(error), "{error}");
        }
    }
}
