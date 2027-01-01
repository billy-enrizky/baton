//! JSONL projection and shared state for `baton exec --stream-json`.

use crate::adapters::TurnEvent;
use crate::status::SCHEMA_VERSION;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StreamPlan {
    pub provider: Option<crate::types::ProviderKey>,
    pub plan_id: Option<String>,
    pub turn_id: Option<String>,
    pub entries: Vec<crate::types::PlanEntry>,
    pub explanation: Option<String>,
}

#[derive(Debug, Default)]
pub struct TurnStreamState {
    pub streamed_text: String,
    pub final_text: String,
    pub saw_output: bool,
    pub plan: Option<StreamPlan>,
}

/// Applies one turn event to the stream state. Both the live loop and the
/// post-terminal drain use this, so scheduling cannot change the result text.
pub fn apply_turn_event(state: &mut TurnStreamState, event: &TurnEvent) {
    match event {
        TurnEvent::TextDelta { text } if !text.is_empty() => {
            state.streamed_text.push_str(text);
            state.saw_output = true;
        }
        TurnEvent::AssistantText { text } if !text.is_empty() => {
            state.final_text = text.clone();
            state.saw_output = true;
        }
        TurnEvent::TurnCompleted { final_text, .. } if !final_text.is_empty() => {
            state.final_text = final_text.clone();
            state.saw_output = true;
        }
        TurnEvent::PlanUpdated {
            provider,
            plan_id,
            turn_id,
            entries,
            explanation,
        } => {
            state.plan = Some(StreamPlan {
                provider: Some(provider.clone()),
                plan_id: plan_id.clone(),
                turn_id: turn_id.clone(),
                entries: entries.clone(),
                explanation: explanation.clone(),
            });
        }
        TurnEvent::PlanRemoved { provider, plan_id }
            if state.plan.as_ref().is_some_and(|plan| {
                plan.provider.as_ref() == Some(provider)
                    && plan.plan_id.as_deref() == Some(plan_id.as_str())
            }) =>
        {
            state.plan = None;
        }
        _ => {}
    }
}

/// Serializes one live turn event. The exhaustive match keeps a new variant
/// visible until it gets a stream shape.
pub fn turn_event_json(thread_id: &str, event: &TurnEvent) -> Value {
    let mut value = match event {
        TurnEvent::ProviderTurnId { id } => json!({
            "type": "provider_turn_id",
            "id": id,
        }),
        TurnEvent::ProviderSession {
            native_session_id,
            rollout_path,
        } => json!({
            "type": "provider_session",
            "native_session_id": native_session_id,
            "rollout_path": rollout_path,
        }),
        TurnEvent::TextDelta { text } => json!({
            "type": "text_delta",
            "text": text,
        }),
        TurnEvent::ReasoningDelta { text } => json!({
            "type": "reasoning_delta",
            "text": text,
        }),
        TurnEvent::AssistantText { text } => json!({
            "type": "assistant_text",
            "text": text,
        }),
        TurnEvent::Notice { text } => json!({
            "type": "notice",
            "text": text,
        }),
        TurnEvent::RetryActivity { kind, message } => json!({
            "type": "retry_activity",
            "kind": kind.as_str(),
            "message": message,
        }),
        TurnEvent::PromptSuggestion { text } => json!({
            "type": "prompt_suggestion",
            "text": text,
        }),
        TurnEvent::ThreadGoal { goal, status } => json!({
            "type": "thread_goal",
            "goal": goal,
            "status": status.as_str(),
            "paused": status.is_paused(),
        }),
        TurnEvent::GoalCheck { objective, reason } => json!({
            "type": "goal_check",
            "objective": objective,
            "reason": reason,
        }),
        TurnEvent::ModelKept { model } => json!({
            "type": "model_kept",
            "model": model,
        }),
        TurnEvent::SubagentStarted {
            id,
            name,
            detail,
            effort,
        } => json!({
            "type": "subagent_started",
            "id": id,
            "name": name,
            "detail": detail,
            "effort": effort,
        }),
        TurnEvent::SubagentFinished {
            id,
            name,
            status,
            detail,
            effort,
        } => json!({
            "type": "subagent_finished",
            "id": id,
            "name": name,
            "status": status,
            "detail": detail,
            "effort": effort,
        }),
        TurnEvent::ToolStarted { id, tool, detail } => json!({
            "type": "tool_started",
            "id": id,
            "tool": tool,
            "detail": detail,
        }),
        TurnEvent::ToolCompleted {
            id,
            tool,
            detail,
            exit_code,
            declined,
        } => json!({
            "type": "tool_completed",
            "id": id,
            "tool": tool,
            "detail": detail,
            "exit_code": exit_code,
            "declined": declined,
        }),
        TurnEvent::ToolInput { id, input } => json!({
            "type": "tool_input",
            "id": id,
            "input": input,
        }),
        TurnEvent::ToolOutput { id, output } => json!({
            "type": "tool_output",
            "id": id,
            "output": output,
        }),
        TurnEvent::ToolProgress { id, label } => json!({
            "type": "tool_progress",
            "id": id,
            "label": label,
        }),
        TurnEvent::DiffPatch { text, .. } => json!({
            "type": "diff_patch",
            "text": text,
        }),
        TurnEvent::BackgroundTasks { tasks } => json!({
            "type": "background_tasks",
            "tasks": tasks
                .iter()
                .map(|task| json!({
                    "id": task.id,
                    "kind": task.kind.as_str(),
                    "description": task.description,
                    "awaited": task.awaited,
                    "needs_user_action": task.needs_user_action,
                }))
                .collect::<Vec<_>>(),
        }),
        TurnEvent::ApprovalRequest {
            id,
            kind,
            summary,
            choices,
            ..
        } => json!({
            "type": "approval_request",
            "id": id,
            "kind": kind,
            "summary": summary,
            "choices": choices,
        }),
        TurnEvent::QuestionRequest { id, questions, .. } => json!({
            "type": "question_request",
            "id": id,
            "questions": questions,
        }),
        TurnEvent::PlanUpdated {
            provider,
            plan_id,
            turn_id,
            entries,
            explanation,
        } => json!({
            "type": "plan_updated",
            "provider": provider.as_str(),
            "plan_id": plan_id,
            "turn_id": turn_id,
            "explanation": explanation,
            "entries": entries,
        }),
        TurnEvent::PlanRemoved { provider, plan_id } => json!({
            "type": "plan_removed",
            "provider": provider.as_str(),
            "plan_id": plan_id,
        }),
        TurnEvent::RateLimits {
            provider,
            key,
            info,
            ..
        } => json!({
            "type": "rate_limits",
            "provider": provider.as_str(),
            "key": key.as_str(),
            "rate_limits": info,
        }),
        TurnEvent::Usage { usage } => json!({
            "type": "usage",
            "usage": usage,
        }),
        TurnEvent::ContextWindow { tokens } => json!({
            "type": "context_window",
            "tokens": tokens,
        }),
        TurnEvent::ContextUsed { tokens } => json!({
            "type": "context_used",
            "tokens": tokens,
        }),
        TurnEvent::TurnCompleted {
            final_text,
            usage,
            native_session_id,
            ..
        } => json!({
            "type": "turn_completed",
            "text": final_text,
            "usage": usage,
            "native_session_id": native_session_id,
        }),
        TurnEvent::TurnInterrupted { reason } => json!({
            "type": "turn_interrupted",
            "reason": reason,
        }),
        TurnEvent::TurnFailed { error } => json!({
            "type": "turn_failed",
            "error": error,
        }),
    };
    let object = value.as_object_mut().expect("stream events are objects");
    object.insert("schema_version".into(), json!(SCHEMA_VERSION));
    object.insert("thread_id".into(), json!(thread_id));
    value
}

pub struct ExecResult<'a> {
    pub thread_id: &'a str,
    pub effort: Option<&'a str>,
    pub ok: bool,
    pub phase: &'a str,
    pub error: Option<&'a str>,
    pub text: &'a str,
    pub worker_followup: Option<&'a crate::orchestrate::WorkerFollowupOutcome>,
    pub review: Option<&'a crate::orchestrate::FollowupReview>,
    pub plan: Option<&'a StreamPlan>,
}

/// One result shape for normal completion and timeout. Callers add
/// `"type": "result"` for the JSONL stream; `--json` keeps its old shape.
pub fn result_json(result: &ExecResult<'_>) -> Value {
    json!({
        "schema_version": SCHEMA_VERSION,
        "thread_id": result.thread_id,
        "effort": result.effort,
        "ok": result.ok,
        "phase": result.phase,
        "error": result.error,
        "text": result.text,
        "worker_followup": result.worker_followup.map(|outcome| json!({
            "run_id": outcome.run_id,
            "task_id": outcome.task_id,
            "status": outcome.status,
            "commit": outcome.commit,
            "question": outcome.question,
            "error": outcome.error,
        })),
        "review": result.review.map(|review| json!({
            "run_id": review.run_id,
            "task_id": review.task_id,
            "status": review.status,
            "text": review.text,
        })),
        "plan": result.plan.map(|plan| json!({
            "provider": plan.provider.as_ref().map(|provider| provider.as_str()),
            "plan_id": plan.plan_id,
            "turn_id": plan.turn_id,
            "explanation": plan.explanation,
            "entries": plan.entries,
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        ApprovalChoice, PlanEntry, ProviderId, QuestionPrompt, RateLimitInfo, RateLimitWindow,
        TurnUsage,
    };

    fn completed(final_text: &str) -> TurnEvent {
        TurnEvent::TurnCompleted {
            final_text: final_text.into(),
            usage: None,
            native_session_id: None,
            rollout_path: None,
        }
    }

    #[test]
    fn rate_limit_events_carry_the_snapshot() {
        let event = TurnEvent::RateLimits {
            provider: ProviderId::Codex,
            key: ProviderId::Codex.into(),
            info: Box::new(RateLimitInfo {
                plan_type: Some("plus".into()),
                primary: Some(RateLimitWindow {
                    used_percent: 12,
                    window_duration_mins: Some(300),
                    resets_at: Some(1_767_000_000),
                }),
                secondary: None,
                credits_balance: Some("12.50".into()),
                credits_unlimited: false,
                windows: Vec::new(),
                spend: None,
                local_usage: None,
                reset_credits: None,
                reported_at: "2026-11-26T03:00:00Z".into(),
            }),
            profile: crate::adapters::TurnProfileSnapshot::Unspecified,
            codex_profile_digest: None,
        };
        let value = turn_event_json("thread-1", &event);
        assert_eq!(value["type"], "rate_limits");
        assert_eq!(value["provider"], "codex");
        assert_eq!(value["rate_limits"]["plan_type"], "plus");
        assert_eq!(value["rate_limits"]["primary"]["used_percent"], 12);
    }

    #[test]
    fn rate_limit_events_carry_named_windows() {
        let event = TurnEvent::RateLimits {
            provider: ProviderId::Antigravity,
            key: ProviderId::Antigravity.into(),
            info: Box::new(RateLimitInfo {
                plan_type: Some("subscription".into()),
                primary: None,
                secondary: None,
                credits_balance: None,
                credits_unlimited: false,
                windows: vec![crate::types::NamedRateLimitWindow {
                    id: "gemini-5h".into(),
                    label: "Gemini 5-hour".into(),
                    kind: "session".into(),
                    used_percent: 10,
                    window_duration_mins: Some(300),
                    resets_at: None,
                }],
                spend: None,
                local_usage: None,
                reset_credits: None,
                reported_at: "2026-11-26T03:00:00Z".into(),
            }),
            profile: crate::adapters::TurnProfileSnapshot::Unspecified,
            codex_profile_digest: None,
        };
        let value = turn_event_json("thread-1", &event);
        assert_eq!(value["provider"], "antigravity");
        assert_eq!(value["rate_limits"]["windows"][0]["label"], "Gemini 5-hour");
        assert_eq!(value["rate_limits"]["windows"][0]["used_percent"], 10);
    }

    #[test]
    fn rate_limit_events_carry_gateway_spend() {
        let event = TurnEvent::RateLimits {
            provider: ProviderId::Codex,
            key: ProviderId::Codex.into(),
            info: Box::new(RateLimitInfo {
                plan_type: Some("Gateway".into()),
                primary: None,
                secondary: None,
                credits_balance: None,
                credits_unlimited: false,
                windows: Vec::new(),
                spend: Some(crate::types::RateLimitSpend {
                    unit: "usd".into(),
                    limit: "25000".into(),
                    used: "8000".into(),
                    remaining_percent: 68,
                    resets_at: Some(1_767_000_000),
                    reached: Some(true),
                }),
                local_usage: None,
                reset_credits: None,
                reported_at: "2026-11-26T03:00:00Z".into(),
            }),
            profile: crate::adapters::TurnProfileSnapshot::Unspecified,
            codex_profile_digest: None,
        };
        let value = turn_event_json("thread-1", &event);
        assert_eq!(value["rate_limits"]["spend"]["unit"], "usd");
        assert_eq!(value["rate_limits"]["spend"]["limit"], "25000");
        assert_eq!(value["rate_limits"]["spend"]["reached"], true);
    }

    #[test]
    fn drained_deltas_still_count_as_output() {
        let mut state = TurnStreamState::default();
        apply_turn_event(
            &mut state,
            &TurnEvent::TextDelta {
                text: "hello".into(),
            },
        );
        apply_turn_event(&mut state, &completed(""));
        assert_eq!(state.streamed_text, "hello");
        assert!(state.saw_output);
        assert!(state.final_text.is_empty());
    }

    #[test]
    fn assistant_text_is_a_fallback_and_completion_wins() {
        let mut state = TurnStreamState::default();
        apply_turn_event(
            &mut state,
            &TurnEvent::AssistantText {
                text: "draft".into(),
            },
        );
        assert_eq!(state.final_text, "draft");
        assert!(state.saw_output);
        apply_turn_event(&mut state, &completed("final"));
        assert_eq!(state.final_text, "final");
    }

    #[test]
    fn live_events_carry_the_schema_and_thread() {
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::TextDelta {
                text: "hello".into(),
            },
        );
        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["thread_id"], "thread-1");
        assert_eq!(value["type"], "text_delta");
        assert_eq!(value["text"], "hello");
    }

    #[test]
    fn tool_and_usage_events_keep_their_fields() {
        let tool = turn_event_json(
            "thread-1",
            &TurnEvent::ToolCompleted {
                id: Some("call-1".into()),
                tool: "shell".into(),
                detail: Some("ls".into()),
                exit_code: Some(0),
                declined: false,
            },
        );
        assert_eq!(tool["type"], "tool_completed");
        assert_eq!(tool["id"], "call-1");
        assert_eq!(tool["exit_code"], 0);

        let usage = turn_event_json(
            "thread-1",
            &TurnEvent::Usage {
                usage: TurnUsage {
                    input_tokens: 3,
                    output_tokens: 2,
                    cache_read_tokens: 1,
                    cache_creation_tokens: 4,
                    cost_usd: Some(0.25),
                },
            },
        );
        assert_eq!(usage["usage"]["input_tokens"], 3);
        assert_eq!(usage["usage"]["cache_creation_tokens"], 4);
        assert_eq!(usage["usage"]["cost_usd"], 0.25);
    }

    #[test]
    fn subagent_events_keep_their_fields() {
        let started = turn_event_json(
            "thread-1",
            &TurnEvent::SubagentStarted {
                id: Some("call-1".into()),
                name: "gpt-5".into(),
                detail: Some("inspect the parser".into()),
                effort: Some("high".into()),
            },
        );
        assert_eq!(started["type"], "subagent_started");
        assert_eq!(started["thread_id"], "thread-1");
        assert_eq!(started["id"], "call-1");
        assert_eq!(started["name"], "gpt-5");
        assert_eq!(started["detail"], "inspect the parser");
        assert_eq!(started["effort"], "high");

        let finished = turn_event_json(
            "thread-1",
            &TurnEvent::SubagentFinished {
                id: Some("call-1".into()),
                name: "gpt-5".into(),
                status: "done".into(),
                detail: None,
                effort: None,
            },
        );
        assert_eq!(finished["type"], "subagent_finished");
        assert_eq!(finished["thread_id"], "thread-1");
        assert_eq!(finished["status"], "done");
        assert!(finished["detail"].is_null());
        assert!(finished["effort"].is_null());
    }

    #[test]
    fn background_tasks_keep_their_roster() {
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::BackgroundTasks {
                tasks: vec![crate::adapters::BackgroundTask {
                    id: "bg-1".into(),
                    kind: crate::adapters::BackgroundTaskKind::Command,
                    description: Some("Sign in".into()),
                    awaited: true,
                    needs_user_action: true,
                    outcome: None,
                }],
            },
        );
        assert_eq!(value["type"], "background_tasks");
        assert_eq!(value["tasks"][0]["id"], "bg-1");
        assert_eq!(value["tasks"][0]["kind"], "command");
        assert_eq!(value["tasks"][0]["description"], "Sign in");
        assert_eq!(value["tasks"][0]["awaited"], true);
        assert_eq!(value["tasks"][0]["needs_user_action"], true);
    }

    #[test]
    fn terminal_events_keep_their_verdict_shape() {
        let completed = turn_event_json(
            "thread-1",
            &TurnEvent::TurnCompleted {
                final_text: "done".into(),
                usage: Some(TurnUsage {
                    input_tokens: 3,
                    output_tokens: 2,
                    ..Default::default()
                }),
                native_session_id: Some("native-1".into()),
                rollout_path: None,
            },
        );
        assert_eq!(completed["type"], "turn_completed");
        assert_eq!(completed["text"], "done");
        assert_eq!(completed["native_session_id"], "native-1");

        let failed = turn_event_json(
            "thread-1",
            &TurnEvent::TurnFailed {
                error: "boom".into(),
            },
        );
        assert_eq!(failed["type"], "turn_failed");
        assert_eq!(failed["error"], "boom");
    }

    #[test]
    fn approval_events_do_not_leak_the_responder() {
        let (respond, _receiver) = tokio::sync::oneshot::channel();
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::ApprovalRequest {
                id: "approval-1".into(),
                kind: "command".into(),
                summary: "rm -rf /tmp/x".into(),
                choices: vec![ApprovalChoice {
                    id: "accept".into(),
                    label: "Allow once".into(),
                    kind: "allow_once".into(),
                }],
                respond,
            },
        );
        assert_eq!(value["type"], "approval_request");
        assert_eq!(value["id"], "approval-1");
        assert_eq!(value["choices"][0]["label"], "Allow once");
        assert!(value.get("respond").is_none());
    }

    #[test]
    fn question_events_do_not_leak_the_responder() {
        let (respond, _receiver) = tokio::sync::oneshot::channel();
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::QuestionRequest {
                id: "question-1".into(),
                questions: vec![QuestionPrompt {
                    id: "choice".into(),
                    header: "Fixture".into(),
                    question: "Pick one".into(),
                    options: Vec::new(),
                    allow_custom: true,
                    multi_select: false,
                    max_selections: None,
                    secret: false,
                    single_line: false,
                }],
                source: None,
                respond,
            },
        );
        assert_eq!(value["type"], "question_request");
        assert_eq!(value["questions"][0]["header"], "Fixture");
        assert!(value.get("respond").is_none());
    }

    #[test]
    fn stream_state_keeps_the_last_plan_and_clears_on_removal() {
        let mut state = TurnStreamState::default();
        apply_turn_event(
            &mut state,
            &TurnEvent::PlanUpdated {
                provider: crate::types::ProviderId::Codex.into(),
                plan_id: Some("plan-1".into()),
                turn_id: Some("turn-1".into()),
                entries: vec![crate::types::PlanEntry {
                    content: "step one".into(),
                    status: "in_progress".into(),
                    priority: None,
                    kind: crate::types::PlanKind::Items,
                    uri: None,
                }],
                explanation: Some("check".into()),
            },
        );
        let plan = state.plan.as_ref().expect("the last plan");
        assert_eq!(plan.provider, Some(crate::types::ProviderId::Codex.into()));
        assert_eq!(plan.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(plan.entries[0].content, "step one");
        assert_eq!(plan.explanation.as_deref(), Some("check"));

        apply_turn_event(
            &mut state,
            &TurnEvent::PlanRemoved {
                provider: crate::types::ProviderId::Codex.into(),
                plan_id: "other-plan".into(),
            },
        );
        assert!(state.plan.is_some(), "another plan id must not clear it");
        apply_turn_event(
            &mut state,
            &TurnEvent::PlanRemoved {
                provider: crate::types::ProviderId::Codex.into(),
                plan_id: "plan-1".into(),
            },
        );
        assert!(state.plan.is_none());
    }

    #[test]
    fn result_json_carries_the_plan() {
        let plan = StreamPlan {
            provider: Some(crate::types::ProviderId::Codex.into()),
            plan_id: None,
            turn_id: Some("turn-1".into()),
            entries: vec![crate::types::PlanEntry {
                content: "step one".into(),
                status: "completed".into(),
                priority: Some("high".into()),
                kind: crate::types::PlanKind::Items,
                uri: None,
            }],
            explanation: Some("check".into()),
        };
        let value = result_json(&ExecResult {
            thread_id: "thread-1",
            effort: None,
            ok: true,
            phase: "completed",
            error: None,
            text: "done",
            worker_followup: None,
            review: None,
            plan: Some(&plan),
        });
        assert_eq!(value["plan"]["provider"], "codex");
        assert_eq!(value["plan"]["turn_id"], "turn-1");
        assert_eq!(value["plan"]["explanation"], "check");
        assert_eq!(value["plan"]["entries"][0]["content"], "step one");
        assert_eq!(value["plan"]["entries"][0]["status"], "completed");
        assert_eq!(value["plan"]["entries"][0]["priority"], "high");
    }

    #[test]
    fn plan_events_keep_the_entries_and_explanation() {
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::PlanUpdated {
                provider: crate::types::ProviderId::Codex.into(),
                plan_id: Some("plan-1".into()),
                turn_id: Some("turn-plan".into()),
                entries: vec![PlanEntry {
                    content: "Inspect the parser".into(),
                    status: "in_progress".into(),
                    priority: Some("high".into()),
                    kind: crate::types::PlanKind::Items,
                    uri: None,
                }],
                explanation: Some("One check".into()),
            },
        );
        assert_eq!(value["type"], "plan_updated");
        assert_eq!(value["provider"], "codex");
        assert_eq!(value["plan_id"], "plan-1");
        assert_eq!(value["turn_id"], "turn-plan");
        assert_eq!(value["explanation"], "One check");
        assert_eq!(value["entries"][0]["content"], "Inspect the parser");
        assert_eq!(value["entries"][0]["status"], "in_progress");
        assert_eq!(value["entries"][0]["priority"], "high");
    }

    #[test]
    fn plan_document_entries_carry_kind_and_uri() {
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::PlanUpdated {
                provider: crate::types::ProviderId::Antigravity.into(),
                plan_id: Some("plan-doc".into()),
                turn_id: None,
                entries: vec![
                    PlanEntry::markdown("# Ship it"),
                    PlanEntry::file("file:///workspace/PLAN.md"),
                ],
                explanation: None,
            },
        );
        assert_eq!(value["entries"][0]["kind"], "markdown");
        assert_eq!(value["entries"][0]["content"], "# Ship it");
        assert_eq!(value["entries"][1]["kind"], "file");
        assert_eq!(value["entries"][1]["uri"], "file:///workspace/PLAN.md");
        assert!(value["entries"][0].get("uri").is_none());
    }

    #[test]
    fn plan_removal_keeps_the_plan_id() {
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::PlanRemoved {
                provider: crate::types::ProviderId::Antigravity.into(),
                plan_id: "plan-1".into(),
            },
        );
        assert_eq!(value["type"], "plan_removed");
        assert_eq!(value["provider"], "antigravity");
        assert_eq!(value["plan_id"], "plan-1");
    }

    #[test]
    fn normal_and_timeout_results_share_one_shape() {
        let normal = result_json(&ExecResult {
            thread_id: "thread-1",
            effort: Some("high"),
            ok: true,
            phase: "completed",
            error: None,
            text: "done",
            worker_followup: None,
            review: None,
            plan: None,
        });
        let timeout = result_json(&ExecResult {
            thread_id: "thread-1",
            effort: None,
            ok: false,
            phase: "unverified",
            error: Some("exec timed out after 300s"),
            text: "",
            worker_followup: None,
            review: None,
            plan: None,
        });
        let normal_keys: Vec<&String> = normal.as_object().unwrap().keys().collect();
        let timeout_keys: Vec<&String> = timeout.as_object().unwrap().keys().collect();
        assert_eq!(normal_keys, timeout_keys);
        assert!(normal["worker_followup"].is_null());
    }

    #[test]
    fn prompt_suggestion_event_carries_its_text() {
        let value = turn_event_json(
            "thread-1",
            &TurnEvent::PromptSuggestion {
                text: "add tests for subtract".into(),
            },
        );
        assert_eq!(value["type"], "prompt_suggestion");
        assert_eq!(value["thread_id"], "thread-1");
        assert_eq!(value["text"], "add tests for subtract");
    }

    #[test]
    fn result_json_includes_the_followup_review() {
        let review = crate::orchestrate::FollowupReview {
            run_id: "run-1".into(),
            task_id: "task-1".into(),
            status: "approve".into(),
            text: "APPROVE".into(),
        };
        let value = result_json(&ExecResult {
            thread_id: "thread-1",
            effort: None,
            ok: true,
            phase: "completed",
            error: None,
            text: "done",
            worker_followup: None,
            review: Some(&review),
            plan: None,
        });
        assert_eq!(value["review"]["run_id"], "run-1");
        assert_eq!(value["review"]["task_id"], "task-1");
        assert_eq!(value["review"]["status"], "approve");
        assert_eq!(value["review"]["text"], "APPROVE");
    }
}
