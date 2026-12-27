//! Stable, line-oriented thread status for humans and agents.

use crate::types::{GoalStatus, PermissionMode, ProviderKey, SessionMode, TurnPhase};

pub const SCHEMA_VERSION: u32 = 1;
pub const STALE_HINT: &str = "if no baton process is attached, this turn is stale and will be marked unverified on the next open";

#[derive(Debug, Clone)]
pub struct TurnStatus {
    pub turn: i64,
    pub phase: TurnPhase,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub error: Option<String>,
    pub provider_turn_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ThreadStatus {
    pub thread_id: String,
    pub title: String,
    pub provider: ProviderKey,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub permission_mode: PermissionMode,
    pub session_mode: SessionMode,
    pub goal: Option<String>,
    pub goal_status: GoalStatus,
    pub goal_checks: i64,
    pub goal_last_check: Option<String>,
    pub latest_turn: Option<TurnStatus>,
    pub last_error_class: Option<String>,
    pub usage_limit_reset_at: Option<String>,
    pub turn_count: usize,
    pub queued: Vec<String>,
    pub usage: Option<String>,
}

fn preview(text: &str) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    let mut out: String = first.chars().take(80).collect();
    if first.chars().count() > 80 {
        out.push('…');
    }
    out
}

pub fn to_json(status: &ThreadStatus) -> serde_json::Value {
    let open_turn = status
        .latest_turn
        .as_ref()
        .map(|turn| !turn.phase.is_terminal())
        .unwrap_or(false);
    let stale_hint = if open_turn { Some(STALE_HINT) } else { None };
    let latest_turn = status.latest_turn.as_ref().map(|turn| {
        serde_json::json!({
            "turn": turn.turn,
            "phase": turn.phase.as_str(),
            "started_at": turn.started_at,
            "ended_at": turn.ended_at,
            "error": turn.error,
            "provider_turn_id": turn.provider_turn_id,
        })
    });
    serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "thread_id": status.thread_id,
        "title": status.title,
        "provider": status.provider.as_str(),
        "model": status.model,
        "reasoning_effort": status.reasoning_effort,
        "permission_mode": status.permission_mode.as_str(),
        "session_mode": status.session_mode.as_str(),
        "goal": status.goal,
        "goal_paused": status.goal_status.is_paused(),
        "goal_status": status.goal_status.as_str(),
        "goal_checks": status.goal_checks,
        "goal_last_check": status.goal_last_check,
        "latest_turn": latest_turn,
        "last_error_class": status.last_error_class,
        "usage_limit_reset_at": status.usage_limit_reset_at,
        "turn_count": status.turn_count,
        "queue": status.queued,
        "queue_count": status.queued.len(),
        "usage": status.usage,
        "next_action": next_action(status),
        "open_turn": open_turn,
        "stale_hint": stale_hint,
    })
}

/// The same shape as `to_json`, with null thread fields, for a directory with
/// no threads. Agents can parse it without a special empty response.
pub fn empty_json() -> serde_json::Value {
    serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "thread_id": null,
        "title": null,
        "provider": null,
        "model": null,
        "reasoning_effort": null,
        "permission_mode": null,
        "session_mode": null,
        "goal": null,
        "goal_paused": false,
        "goal_status": null,
        "goal_checks": 0,
        "goal_last_check": null,
        "latest_turn": null,
        "last_error_class": null,
        "usage_limit_reset_at": null,
        "turn_count": 0,
        "queue": [],
        "queue_count": 0,
        "usage": null,
        "next_action": "start a thread with baton",
        "open_turn": false,
        "stale_hint": null,
    })
}

/// The T3-style structured failure summary for a failed latest turn. A
/// completed or open turn has no failure class; a usage-limit class may carry
/// the provider reset parsed from the error or the thread profile's cooldown.
pub fn failure_fields(
    latest_turn: Option<&TurnStatus>,
    cooldown_reset_at: Option<&str>,
) -> (Option<&'static str>, Option<String>) {
    let Some(turn) = latest_turn.filter(|turn| turn.phase == TurnPhase::Failed) else {
        return (None, None);
    };
    let error = turn.error.as_deref().unwrap_or("");
    let class = crate::provider_failure::classify(error);
    if class != crate::provider_failure::USAGE_LIMIT {
        return (Some(class), None);
    }
    let reference = turn
        .ended_at
        .as_deref()
        .or(Some(turn.started_at.as_str()))
        .and_then(crate::snooze::parse_timestamp)
        .map(|instant| instant.timestamp())
        .unwrap_or_else(|| chrono::Utc::now().timestamp());
    let reset = crate::provider_failure::usage_limit_reset_at(error, reference)
        .map(format_reset_at)
        .or_else(|| cooldown_reset_at.and_then(normalize_reset_at));
    (Some(class), reset)
}

fn normalize_reset_at(value: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|instant| format_reset_at(instant.with_timezone(&chrono::Utc)))
}

fn format_reset_at(instant: chrono::DateTime<chrono::Utc>) -> String {
    instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// One plain-language answer to "what do I do now?" for humans and agents.
pub fn next_action(status: &ThreadStatus) -> &'static str {
    match status.latest_turn.as_ref().map(|turn| turn.phase) {
        None => "ready for the first message",
        Some(TurnPhase::Queued) => "waiting to start",
        Some(TurnPhase::Running) => "working; wait or interrupt with Ctrl+C",
        Some(TurnPhase::Settling) => "finishing up",
        Some(TurnPhase::Completed) => "ready for the next message",
        Some(TurnPhase::Failed) => "read the error, then send another message",
        Some(TurnPhase::Interrupted) => "send another message to continue",
        Some(TurnPhase::Unverified) => {
            "check the running baton process; this turn is reconciled on next open"
        }
    }
}

pub fn render(status: &ThreadStatus) -> String {
    let mut lines = Vec::new();
    lines.push(format!("thread: {}  {}", status.thread_id, status.title));
    lines.push(format!("now: {}", next_action(status)));
    lines.push(format!("provider: {}/{}", status.provider, status.model));
    if let Some(effort) = &status.reasoning_effort {
        lines.push(format!("effort: {effort}"));
    }
    lines.push(format!("session: {}", status.session_mode));
    lines.push(format!("mode: {}", status.permission_mode));
    match &status.goal {
        Some(goal) => {
            let suffix = match status.goal_status {
                GoalStatus::Active => "",
                GoalStatus::Paused => " (paused)",
                GoalStatus::Blocked => " (blocked)",
                GoalStatus::UsageLimited | GoalStatus::BudgetLimited => " (limited)",
                GoalStatus::Complete => " (complete)",
            };
            lines.push(format!("goal: {goal}{suffix}"));
            if status.goal_checks > 0 {
                lines.push(format!("goal checks: {}", status.goal_checks));
                if let Some(last_check) = &status.goal_last_check {
                    lines.push(format!(
                        "last goal check: {}",
                        crate::sanitize::sanitize_terminal_text(last_check)
                    ));
                }
            }
        }
        None => lines.push("goal: none".to_string()),
    }
    lines.push(format!("turns: {}", status.turn_count));
    match &status.latest_turn {
        Some(turn) => {
            let ended = turn.ended_at.as_deref().unwrap_or("running");
            lines.push(format!(
                "turn: {} {} (started {}, ended {})",
                turn.turn,
                turn.phase.as_str(),
                turn.started_at,
                ended
            ));
            if let Some(provider_turn_id) = &turn.provider_turn_id {
                lines.push(format!("provider turn: {provider_turn_id}"));
            }
            if let Some(error) = &turn.error {
                lines.push(format!("error: {}", preview(error)));
            }
            if let Some(class) = &status.last_error_class {
                lines.push(format!("error class: {class}"));
            }
            if let Some(reset) = &status.usage_limit_reset_at {
                lines.push(format!("usage limit resets: {reset}"));
            }
            if !turn.phase.is_terminal() {
                lines.push(
                    "note: this turn is still open; if no baton process is running it is stale and will be marked unverified on the next open"
                        .to_string(),
                );
            }
        }
        None => lines.push("turn: none".to_string()),
    }
    if status.queued.is_empty() {
        lines.push("queue: empty".to_string());
    } else {
        lines.push(format!("queue: {} waiting", status.queued.len()));
        for item in &status.queued {
            lines.push(format!("  - {}", preview(item)));
        }
    }
    if let Some(usage) = &status.usage {
        lines.push(format!("usage: {usage}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ProviderId;

    fn status() -> ThreadStatus {
        ThreadStatus {
            thread_id: "thread-1".into(),
            title: "fix login".into(),
            provider: ProviderId::Codex.into(),
            model: "model-1".into(),
            reasoning_effort: Some("high".into()),
            permission_mode: PermissionMode::Plan,
            session_mode: SessionMode::Orchestrate,
            goal: Some("ship the fix".into()),
            goal_status: GoalStatus::Paused,
            goal_checks: 2,
            goal_last_check: Some("Verify the test result.".into()),
            latest_turn: Some(TurnStatus {
                turn: 3,
                phase: TurnPhase::Failed,
                started_at: "2026-11-11T00:00:00Z".into(),
                ended_at: Some("2026-11-11T00:00:05Z".into()),
                error: Some("provider died".into()),
                provider_turn_id: Some("provider-turn-3".into()),
            }),
            last_error_class: Some("provider_error".into()),
            usage_limit_reset_at: None,
            turn_count: 3,
            queued: vec!["follow up".into(), "second\nline".into()],
            usage: Some("in 1.0k, out 100, cache 50%".into()),
        }
    }

    #[test]
    fn names_a_configured_agent_instead_of_the_builtin_fallback() {
        let mut status = status();
        status.provider = ProviderKey::from_stored("my-agent");
        assert!(render(&status).contains("provider: my-agent/model-1"));
        assert_eq!(to_json(&status)["provider"], "my-agent");
    }

    #[test]
    fn renders_stable_lines_for_agents() {
        let text = render(&status());
        assert!(text.contains("thread: thread-1  fix login"));
        assert!(text.contains("now: read the error, then send another message"));
        assert!(text.contains("provider: codex/model-1"));
        assert!(text.contains("effort: high"));
        assert!(text.contains("mode: plan"));
        assert!(text.contains("goal: ship the fix (paused)"));
        assert!(text.contains("goal checks: 2"));
        assert!(text.contains("last goal check: Verify the test result."));
        let active = ThreadStatus {
            goal_status: GoalStatus::Active,
            ..status()
        };
        assert!(render(&active).contains("goal: ship the fix\n"));
        let blocked = ThreadStatus {
            goal_status: GoalStatus::Blocked,
            ..status()
        };
        assert!(render(&blocked).contains("goal: ship the fix (blocked)"));
        let limited = ThreadStatus {
            goal_status: GoalStatus::BudgetLimited,
            ..status()
        };
        assert!(render(&limited).contains("goal: ship the fix (limited)"));
        let complete = ThreadStatus {
            goal_status: GoalStatus::Complete,
            ..status()
        };
        assert!(render(&complete).contains("goal: ship the fix (complete)"));
        assert!(text.contains("turns: 3"));
        assert!(text
            .contains("turn: 3 failed (started 2026-11-11T00:00:00Z, ended 2026-11-11T00:00:05Z)"));
        assert!(text.contains("provider turn: provider-turn-3"));
        assert!(text.contains("error: provider died"));
        assert!(text.contains("error class: provider_error"));
        assert!(!text.contains("usage limit resets:"));
        assert!(text.contains("queue: 2 waiting"));
        assert!(text.contains("  - follow up"));
        assert!(text.contains("  - second"));
        assert!(text.contains("usage: in 1.0k, out 100, cache 50%"));
    }

    #[test]
    fn json_exposes_the_same_state() {
        let value = to_json(&status());
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["thread_id"], "thread-1");
        assert_eq!(value["reasoning_effort"], "high");
        assert_eq!(value["permission_mode"], "plan");
        assert_eq!(value["goal_status"], "paused");
        assert_eq!(value["goal_paused"], true);
        assert_eq!(value["goal_checks"], 2);
        assert_eq!(value["goal_last_check"], "Verify the test result.");
        assert_eq!(value["latest_turn"]["phase"], "failed");
        assert_eq!(value["turn_count"], 3);
        assert_eq!(value["queue_count"], 2);
        assert_eq!(value["queue"][0], "follow up");
        assert_eq!(
            value["next_action"],
            "read the error, then send another message"
        );
        assert_eq!(value["last_error_class"], "provider_error");
        assert!(value["usage_limit_reset_at"].is_null());
        assert_eq!(value["open_turn"], false);
        assert_eq!(value["stale_hint"], serde_json::Value::Null);
    }

    #[test]
    fn empty_json_keeps_the_status_shape() {
        let value = empty_json();
        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert!(value["thread_id"].is_null());
        assert!(value["latest_turn"].is_null());
        assert!(value["last_error_class"].is_null());
        assert!(value["usage_limit_reset_at"].is_null());
        assert_eq!(value["turn_count"], 0);
        assert_eq!(value["queue_count"], 0);
        assert_eq!(value["next_action"], "start a thread with baton");
        assert_eq!(value["open_turn"], false);
    }

    #[test]
    fn next_action_covers_every_phase() {
        let mut value = status();
        let template = value.latest_turn.clone().expect("test status has a turn");
        value.latest_turn = None;
        assert_eq!(next_action(&value), "ready for the first message");
        value.latest_turn = Some(template);
        for (phase, expected) in [
            (TurnPhase::Queued, "waiting to start"),
            (TurnPhase::Running, "working; wait or interrupt with Ctrl+C"),
            (TurnPhase::Settling, "finishing up"),
            (TurnPhase::Completed, "ready for the next message"),
            (
                TurnPhase::Failed,
                "read the error, then send another message",
            ),
            (TurnPhase::Interrupted, "send another message to continue"),
            (
                TurnPhase::Unverified,
                "check the running baton process; this turn is reconciled on next open",
            ),
        ] {
            value.latest_turn.as_mut().unwrap().phase = phase;
            assert_eq!(next_action(&value), expected);
        }
    }

    #[test]
    fn failure_fields_classifies_and_resolves_a_usage_limit_reset() {
        let mut turn = TurnStatus {
            turn: 4,
            phase: TurnPhase::Failed,
            started_at: "2029-12-31T00:00:00Z".into(),
            ended_at: Some("2029-12-31T00:00:05Z".into()),
            error: Some("usage limit reached; resets at 2030-01-02T03:04:05Z".into()),
            provider_turn_id: None,
        };
        assert_eq!(
            failure_fields(Some(&turn), None),
            (Some("usage_limit"), Some("2030-01-02T03:04:05.000Z".into()))
        );
        turn.error = Some("usage limit reached; resets at 2030-01-02T03:04:05.123Z".into());
        assert_eq!(
            failure_fields(Some(&turn), None),
            (Some("usage_limit"), Some("2030-01-02T03:04:05.123Z".into())),
            "status keeps the provider-reported millisecond precision"
        );
        turn.error = Some("usage limit reached".into());
        assert_eq!(
            failure_fields(Some(&turn), Some("2031-02-03T04:05:06Z")),
            (Some("usage_limit"), Some("2031-02-03T04:05:06.000Z".into()))
        );
        turn.error = Some("request timed out".into());
        assert_eq!(
            failure_fields(Some(&turn), Some("2031-02-03T04:05:06Z")),
            (Some("transport_error"), None)
        );
        turn.error = None;
        assert_eq!(failure_fields(Some(&turn), None), (Some("unknown"), None));
        turn.phase = TurnPhase::Completed;
        assert_eq!(failure_fields(Some(&turn), None), (None, None));
        assert_eq!(failure_fields(None, None), (None, None));
    }

    #[test]
    fn warns_that_an_open_turn_may_be_stale() {
        let mut value = status();
        value.latest_turn.as_mut().unwrap().phase = TurnPhase::Running;
        value.latest_turn.as_mut().unwrap().ended_at = None;
        let text = render(&value);
        assert!(text.contains("turn: 3 running"));
        assert!(text.contains("still open"));
        assert!(text.contains("marked unverified"));
        let json = to_json(&value);
        assert_eq!(json["open_turn"], true);
        assert!(json["stale_hint"].as_str().unwrap().contains("stale"));
    }

    #[test]
    fn renders_idle_thread_with_empty_queue() {
        let mut value = status();
        value.goal = None;
        value.latest_turn = None;
        value.queued.clear();
        value.usage = None;
        let text = render(&value);
        assert!(text.contains("goal: none"));
        assert!(text.contains("now: ready for the first message"));
        assert!(text.contains("turn: none"));
        assert!(text.contains("queue: empty"));
        assert!(!text.contains("usage:"));
    }

    #[test]
    fn queue_previews_stay_single_line_and_bounded() {
        let mut value = status();
        value.queued = vec![format!("{}\nsecond", "x".repeat(120))];
        let text = render(&value);
        let queue_line = text.lines().find(|line| line.starts_with("  - ")).unwrap();
        assert!(queue_line.ends_with('…'));
        assert!(queue_line.chars().count() < 90);
        assert!(!queue_line.contains("second"));
    }
}
