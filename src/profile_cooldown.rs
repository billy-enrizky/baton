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
use crate::store::{BatonStore, ProfileCooldownRow, ThreadRow};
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
    active_matching(rows, provider, now, |_| None)
}

/// Cooldowns whose stored native Codex profile digest matches the caller's
/// expected digest for that profile key. A row recorded under a different
/// binding is stale and cannot keep the new backend cooling.
pub fn active_matching(
    rows: &[ProfileCooldownRow],
    provider: ProviderId,
    now: i64,
    digest_for: impl Fn(&str) -> Option<String>,
) -> HashMap<String, i64> {
    rows.iter()
        .filter(|row| row.provider == provider)
        .filter(|row| row.codex_profile_digest == digest_for(&row.profile))
        .filter_map(|row| {
            chrono::DateTime::parse_from_rfc3339(&row.until)
                .ok()
                .map(|until| until.timestamp())
                .filter(|until| *until > now)
                .map(|until| (row.profile.clone(), until))
        })
        .collect()
}

fn profile_name(key: &str) -> &str {
    if key.is_empty() {
        "default"
    } else {
        key
    }
}

/// [`active_matching`] with the per-profile digests resolved from the current
/// config file and Codex home.
pub fn active_with_config(
    rows: &[ProfileCooldownRow],
    provider: ProviderId,
    now: i64,
    file: &BatonConfigFile,
    codex_home: &Path,
) -> HashMap<String, i64> {
    active_matching(rows, provider, now, |key| {
        config::scoped_codex_profile_digest(file, provider, profile_name(key), codex_home)
    })
}

/// The stored cooldown deadline for the profile binding a thread resolves to,
/// or None when that binding has no cooldown row.
pub fn thread_cooldown_until(
    store: &BatonStore,
    home: &Path,
    thread: &ThreadRow,
) -> Result<Option<String>> {
    let Some(provider) = thread.provider_key.builtin() else {
        return Ok(None);
    };
    let pin = store.thread_effective_profile(&thread.id, provider)?;
    let config = config::resolve_provider_config_pinned(
        provider,
        home,
        Path::new(&thread.cwd),
        None,
        None,
        None,
        pin.as_deref(),
    );
    let profile = config.profile.as_deref().unwrap_or("");
    Ok(store
        .get_profile_cooldown_row_for(provider, profile, config.codex_profile_digest.as_deref())?
        .map(|row| row.until))
}

/// How far past a stored deadline a room window's new reset must fall before
/// the snapshot proves the provider reset the window early. Matches Orca's
/// ten-minute renewal margin, so a noisy reset estimate cannot free a profile
/// that is still limited.
pub const RENEWAL_MARGIN_SECS: i64 = 10 * 60;

/// True when a snapshot with no reached window shows an early reset: some
/// reported window has room and its new reset moved past `stored_until` plus
/// [`RENEWAL_MARGIN_SECS`]. The caller rejects a snapshot that still reports a
/// reached window, because that case extends the stored deadline instead.
pub fn snapshot_renews_cooldown(
    info: &crate::types::RateLimitInfo,
    stored_until: i64,
    now: i64,
) -> bool {
    let threshold = now.max(stored_until.saturating_add(RENEWAL_MARGIN_SECS));
    let room = |used_percent: i64, resets_at: Option<i64>| {
        used_percent < 100 && resets_at.is_some_and(|stamp| stamp > threshold)
    };
    if let Some(window) = info.primary.as_ref() {
        if room(window.used_percent, window.resets_at) {
            return true;
        }
    }
    if let Some(window) = info.secondary.as_ref() {
        if room(window.used_percent, window.resets_at) {
            return true;
        }
    }
    if info
        .windows
        .iter()
        .any(|window| room(window.used_percent, window.resets_at))
    {
        return true;
    }
    info.spend.as_ref().is_some_and(|spend| {
        spend.reached != Some(true) && spend.resets_at.is_some_and(|stamp| stamp > threshold)
    })
}

/// True when the snapshot was received no earlier than the row that recorded
/// the cooldown. Compared at second granularity because provider snapshots
/// carry whole seconds while store rows carry milliseconds.
pub fn snapshot_is_newer(reported_at: &str, stored_updated_at: &str) -> bool {
    match (
        crate::snooze::parse_timestamp(reported_at),
        crate::snooze::parse_timestamp(stored_updated_at),
    ) {
        (Some(reported), Some(updated)) => reported.timestamp() >= updated.timestamp(),
        _ => false,
    }
}

/// Sign-out keys for one provider whose stored native Codex profile digest
/// matches the current binding.
pub fn sign_out_keys_with_config(
    rows: &[crate::store::ProfileSignOutRow],
    provider: ProviderId,
    file: &BatonConfigFile,
    codex_home: &Path,
) -> std::collections::HashSet<String> {
    rows.iter()
        .filter(|row| row.provider == provider)
        .filter(|row| {
            row.codex_profile_digest
                == config::scoped_codex_profile_digest(
                    file,
                    provider,
                    profile_name(&row.profile),
                    codex_home,
                )
        })
        .map(|row| row.profile.clone())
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
pub fn advance(home: &Path, store: &BatonStore, provider: ProviderId) -> Result<Advance> {
    // Decide under the config lease. A profile chosen by another writer after
    // a lock-free read must not be overwritten by a stale replacement.
    let mut transaction = config::ConfigTransaction::begin(home, true)?;
    let codex_home = crate::paths::codex_global_home();
    // Sign-out rows carry the digest too, so derive the keys from the same
    // config snapshot as the cooldowns.
    let signed_out = sign_out_keys_with_config(
        &store.list_profile_sign_outs()?,
        provider,
        transaction.file(),
        &codex_home,
    );
    let cooling = active_with_config(
        &store.list_profile_cooldowns()?,
        provider,
        chrono::Utc::now().timestamp(),
        transaction.file(),
        &codex_home,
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
            codex_profile_digest: None,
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
    fn a_stale_codex_profile_digest_does_not_keep_the_profile_cooling() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"baton-test-missing-profile"}}"#,
        )
        .unwrap();
        let file = config::load_config_file(home.path()).unwrap_or_default();
        let codex_home = tempfile::tempdir().unwrap();
        // The missing profile file makes the current digest "invalid".
        let now = chrono::Utc::now().timestamp();
        let mut rows = vec![ProfileCooldownRow {
            provider: ProviderId::Codex,
            profile: String::new(),
            until: stamp(600),
            updated_at: stamp(0),
            codex_profile_digest: Some("b90a7eabd017798e".to_string()),
        }];
        assert!(
            active_with_config(&rows, ProviderId::Codex, now, &file, codex_home.path()).is_empty(),
            "a cooldown recorded under another native profile is stale"
        );
        rows[0].codex_profile_digest = Some("invalid".to_string());
        let expected = chrono::DateTime::parse_from_rfc3339(&rows[0].until)
            .unwrap()
            .timestamp();
        assert_eq!(
            active_with_config(&rows, ProviderId::Codex, now, &file, codex_home.path())
                .get("")
                .copied(),
            Some(expected)
        );

        let sign_outs = vec![
            crate::store::ProfileSignOutRow {
                provider: ProviderId::Codex,
                profile: String::new(),
                signed_out_at: stamp(0),
                codex_profile_digest: Some("b90a7eabd017798e".to_string()),
            },
            crate::store::ProfileSignOutRow {
                provider: ProviderId::Codex,
                profile: "work".to_string(),
                signed_out_at: stamp(0),
                codex_profile_digest: None,
            },
        ];
        let keys =
            sign_out_keys_with_config(&sign_outs, ProviderId::Codex, &file, codex_home.path());
        assert!(!keys.contains(""), "a stale sign-out is ignored");
        assert!(keys.contains("work"), "a base sign-out still matches");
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
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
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
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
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
    fn advance_ignores_a_sign_out_from_another_digest() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"codex":{"personal":{"mode":"subscription"},"work":{"mode":"subscription","codexProfile":"baton-test-missing-profile"}}},"activeProfiles":{"codex":"work"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        store
            .mark_profile_signed_out_for(ProviderId::Codex, "work", Some("b90a7eabd017798e"))
            .unwrap();
        assert_eq!(
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
            Advance::NotNeeded,
            "a sign-out recorded under another digest is stale"
        );
        store
            .mark_profile_signed_out_for(ProviderId::Codex, "work", Some("invalid"))
            .unwrap();
        assert!(matches!(
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
            Advance::Moved {
                reason: MoveReason::SignedOut,
                ..
            }
        ));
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
        store
            .mark_profile_signed_out(ProviderId::Codex, "work")
            .unwrap();

        let outcome = advance(home.path(), &store, ProviderId::Codex).unwrap();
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
        store
            .mark_profile_signed_out(ProviderId::Codex, "")
            .unwrap();
        store
            .mark_profile_signed_out(ProviderId::Codex, "work")
            .unwrap();
        assert_eq!(
            advance(home.path(), &store, ProviderId::Codex).unwrap(),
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

    #[test]
    fn thread_cooldown_follows_the_pinned_profile() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"profiles":{"claude":{"work":{"mode":"subscription"},"personal":{"mode":"subscription"}}},"activeProfiles":{"claude":"personal"}}"#,
        )
        .unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "cooldown status".into(),
                cwd: cwd.display().to_string(),
                provider_key: None,
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        let personal = "2030-01-02T03:04:05Z";
        let work = "2031-02-03T04:05:06Z";
        store
            .set_profile_cooldown(ProviderId::Claude, "personal", personal)
            .unwrap();
        store
            .set_profile_cooldown(ProviderId::Claude, "work", work)
            .unwrap();
        assert_eq!(
            thread_cooldown_until(&store, home.path(), &thread).unwrap(),
            Some(personal.to_string())
        );
        store
            .set_thread_profile(&thread.id, ProviderId::Claude, "work")
            .unwrap();
        assert_eq!(
            thread_cooldown_until(&store, home.path(), &thread).unwrap(),
            Some(work.to_string())
        );
        store
            .set_thread_profile(&thread.id, ProviderId::Claude, "")
            .unwrap();
        store
            .set_profile_cooldown(ProviderId::Claude, "", "2032-03-04T05:06:07Z")
            .unwrap();
        assert_eq!(
            thread_cooldown_until(&store, home.path(), &thread).unwrap(),
            Some("2032-03-04T05:06:07Z".to_string())
        );
    }

    #[test]
    fn a_configured_agent_thread_has_no_builtin_provider_cooldown() {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let store = BatonStore::memory().unwrap();
        let thread = store
            .create_thread(crate::store::NewThread {
                title: "configured agent".into(),
                cwd: cwd.display().to_string(),
                provider_key: Some(crate::types::ProviderKey::parse("my-agent").unwrap()),
                current_provider: ProviderId::Claude,
                current_model: None,
            })
            .unwrap();
        store
            .set_profile_cooldown(ProviderId::Claude, "", "2030-01-02T03:04:05Z")
            .unwrap();
        assert_eq!(
            thread_cooldown_until(&store, home.path(), &thread).unwrap(),
            None,
            "a configured agent must not inherit a built-in provider cooldown"
        );
    }

    fn rate_limits(
        primary: Option<(i64, Option<i64>)>,
        secondary: Option<(i64, Option<i64>)>,
    ) -> crate::types::RateLimitInfo {
        let window =
            |(used_percent, resets_at): (i64, Option<i64>)| crate::types::RateLimitWindow {
                used_percent,
                window_duration_mins: Some(300),
                resets_at,
            };
        crate::types::RateLimitInfo {
            plan_type: None,
            primary: primary.map(window),
            secondary: secondary.map(window),
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            local_usage: None,
            reset_credits: None,
            reported_at: stamp(0),
        }
    }

    #[test]
    fn a_room_window_whose_reset_moved_past_the_margin_renews_a_cooldown() {
        let now = 1_800_000_000;
        let stored = now + 7_200;
        let info = rate_limits(Some((40, Some(stored + RENEWAL_MARGIN_SECS + 60))), None);
        assert!(snapshot_renews_cooldown(&info, stored, now));
    }

    #[test]
    fn a_room_window_inside_the_margin_does_not_renew_a_cooldown() {
        let now = 1_800_000_000;
        let stored = now + 7_200;
        let within = rate_limits(Some((40, Some(stored + RENEWAL_MARGIN_SECS - 1))), None);
        assert!(!snapshot_renews_cooldown(&within, stored, now));
        let no_reset = rate_limits(Some((40, None)), None);
        assert!(!snapshot_renews_cooldown(&no_reset, stored, now));
        let exhausted = rate_limits(Some((100, Some(stored + RENEWAL_MARGIN_SECS + 60))), None);
        assert!(!snapshot_renews_cooldown(&exhausted, stored, now));
    }

    #[test]
    fn a_named_window_or_unreached_spend_can_renew_a_cooldown() {
        let now = 1_800_000_000;
        let stored = now + 7_200;
        let mut info = rate_limits(None, None);
        info.windows.push(crate::types::NamedRateLimitWindow {
            id: "weekly".into(),
            label: "Weekly".into(),
            kind: "weekly".into(),
            used_percent: 10,
            window_duration_mins: Some(10_080),
            resets_at: Some(stored + RENEWAL_MARGIN_SECS + 60),
        });
        assert!(snapshot_renews_cooldown(&info, stored, now));

        let mut spend = rate_limits(None, None);
        spend.spend = Some(crate::types::RateLimitSpend {
            unit: "usd".into(),
            limit: "100".into(),
            used: "10".into(),
            remaining_percent: 90,
            resets_at: Some(stored + RENEWAL_MARGIN_SECS + 60),
            reached: Some(false),
        });
        assert!(snapshot_renews_cooldown(&spend, stored, now));
        spend.spend.as_mut().unwrap().reached = Some(true);
        assert!(!snapshot_renews_cooldown(&spend, stored, now));
    }

    #[test]
    fn only_a_snapshot_received_after_the_cooldown_row_renews_it() {
        assert!(snapshot_is_newer(
            "2026-12-27T10:00:00Z",
            "2026-12-27T10:00:00.900Z"
        ));
        assert!(snapshot_is_newer(
            "2026-12-27T10:00:01Z",
            "2026-12-27T10:00:00.900Z"
        ));
        assert!(!snapshot_is_newer(
            "2026-12-27T10:00:00Z",
            "2026-12-27T10:00:01.000Z"
        ));
        assert!(!snapshot_is_newer("not a time", "2026-12-27T10:00:00Z"));
    }
}
