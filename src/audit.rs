//! Append-only audit events for privileged mutations.

use anyhow::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store::{AuditEventRow, BatonStore, NewAuditEvent};
use crate::types::{QuestionAnswer, QuestionPrompt};

pub const HOST_TERMINAL_ACTOR: &str = "host_terminal";
pub const LOCAL_CLI_ACTOR: &str = "local_cli";
pub const HOST_TERMINAL_CONFIRMATION: &str = "host_terminal";
pub const LOCAL_CLI_CONFIRMATION: &str = "local_cli";
pub const MCP_STDIO_ACTOR: &str = "mcp_stdio";
pub const MCP_STDIO_CONFIRMATION: &str = "stdio_spawner";
pub const MCP_HTTP_ACTOR: &str = "mcp_http";
pub const MCP_HTTP_CONFIRMATION: &str = "http_bearer";
pub const REMOTE_ACTOR: &str = "remote_bridge";
pub const REMOTE_CONFIRMATION: &str = "remote_pair";
pub const HOST_ENGINE_ACTOR: &str = "host_engine";
pub const SCHEDULER_ACTOR: &str = "scheduler";
pub const TUI_ACTOR: &str = "tui";
pub const HOST_SESSION_CONFIRMATION: &str = "host_session";
pub const SCHEDULER_CONFIRMATION: &str = "host_schedule";
pub const ADMIN_SCOPE: &str = "admin";
pub const READ_SCOPE: &str = "read";
pub const OPERATE_SCOPE: &str = "operate";
pub const APPROVE_SCOPE: &str = "approve";
pub const GIT_SCOPE: &str = "git";
pub const SETTINGS_SCOPE: &str = "settings";
pub const SOCKET_GRANT_CONFIRMATION: &str = "socket_grant";
pub const ORCHESTRATE_SCOPE: &str = "orchestrate";
pub const DURABLE_RETENTION: &str = "durable";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    GrantMint,
    GrantRenew,
    GrantRevoke,
    TurnSubmit,
    ApprovalDecide,
    QuestionAnswer,
    QuestionCancel,
    GitCommit,
    GitPush,
    GitPr,
    GitReview,
    GitMerge,
    GitSwitch,
    SettingsWrite,
    OrchestrationStart,
    OrchestrationStartRequest,
    OrchestrationSettle,
    MemoryAdd,
    MemoryRemove,
    MemoryClear,
    SnippetAdd,
    SnippetRemove,
    TurnSubmitRequest,
    TurnSteer,
    TurnInterrupt,
    QueueAdd,
    QueueClear,
    QueueDelete,
    QueueEdit,
    ThreadFork,
    ThreadCreate,
    ThreadConfig,
    ThreadPermission,
    ThreadGoal,
    ThreadArchive,
    ThreadUnarchive,
    ThreadDelete,
    TaskStart,
    WorkerKeepOpen,
    ReviewNoteAdd,
    ReviewNoteDelete,
    ReviewNoteSend,
    PtyOpen,
    PtyWrite,
    PtyClose,
    AttachmentStage,
    TabMetadataRead,
    TabSnapshotRead,
    TabGrantCreate,
    TabGrantRevoke,
    TabAction,
    TabActionComplete,
    TabActionUndo,
    TabActionUndoComplete,
    ScheduleAdd,
    ScheduleRemove,
    SchedulePause,
    ScheduleResume,
    ScheduleSkip,
    ScheduleTrigger,
    LimitResume,
    ProjectTrust,
    ProjectTrustDenied,
    ProjectUntrust,
    ProjectTerminalTrust,
    ProjectTerminalUntrust,
    ProjectSetup,
    ProjectTeardown,
    ProjectCreate,
    WorktreeCreate,
    FolderPick,
    SkillToggle,
    SkillPublish,
    LocalImport,
    McpSync,
    McpRestore,
    OpenBrowserInstall,
    HarnessLogin,
    HarnessInstall,
    FileWrite,
    FileCreate,
    FileDelete,
    RemotePair,
    RemoteRevoke,
    SpeechTranscribe,
}

impl AuditAction {
    pub fn as_str(self) -> &'static str {
        match self {
            AuditAction::GrantMint => "grant.mint",
            AuditAction::GrantRenew => "grant.renew",
            AuditAction::GrantRevoke => "grant.revoke",
            AuditAction::TurnSubmit => "turn.submit",
            AuditAction::ApprovalDecide => "approval.decide",
            AuditAction::QuestionAnswer => "question.answer",
            AuditAction::QuestionCancel => "question.cancel",
            AuditAction::GitCommit => "git.commit",
            AuditAction::GitPush => "git.push",
            AuditAction::GitPr => "git.pr",
            AuditAction::GitReview => "git.review",
            AuditAction::GitMerge => "git.merge",
            AuditAction::GitSwitch => "git.switch",
            AuditAction::SettingsWrite => "settings.write",
            AuditAction::OrchestrationStart => "orchestration.start",
            AuditAction::OrchestrationStartRequest => "orchestration.start_request",
            AuditAction::OrchestrationSettle => "orchestration.settle",
            AuditAction::MemoryAdd => "memory.add",
            AuditAction::MemoryRemove => "memory.remove",
            AuditAction::MemoryClear => "memory.clear",
            AuditAction::SnippetAdd => "snippet.add",
            AuditAction::SnippetRemove => "snippet.remove",
            AuditAction::TurnSubmitRequest => "turn.submit_request",
            AuditAction::TurnSteer => "turn.steer",
            AuditAction::TurnInterrupt => "turn.interrupt",
            AuditAction::QueueAdd => "queue.add",
            AuditAction::QueueClear => "queue.clear",
            AuditAction::QueueDelete => "queue.delete",
            AuditAction::QueueEdit => "queue.edit",
            AuditAction::ThreadFork => "thread.fork",
            AuditAction::ThreadCreate => "thread.create",
            AuditAction::ThreadConfig => "thread.config",
            AuditAction::ThreadPermission => "thread.permission",
            AuditAction::ThreadGoal => "thread.goal",
            AuditAction::ThreadArchive => "thread.archive",
            AuditAction::ThreadUnarchive => "thread.unarchive",
            AuditAction::ThreadDelete => "thread.delete",
            AuditAction::TaskStart => "task.start",
            AuditAction::WorkerKeepOpen => "worker.keep_open",
            AuditAction::ReviewNoteAdd => "review.note.add",
            AuditAction::ReviewNoteDelete => "review.note.delete",
            AuditAction::ReviewNoteSend => "review.note.send",
            AuditAction::PtyOpen => "pty.open",
            AuditAction::PtyWrite => "pty.write",
            AuditAction::PtyClose => "pty.close",
            AuditAction::AttachmentStage => "attachment.stage",
            AuditAction::TabMetadataRead => "tab.metadata.read",
            AuditAction::TabSnapshotRead => "tab.snapshot.read",
            AuditAction::TabGrantCreate => "tab.grant.create",
            AuditAction::TabGrantRevoke => "tab.grant.revoke",
            AuditAction::TabAction => "tab.action",
            AuditAction::TabActionComplete => "tab.action.complete",
            AuditAction::TabActionUndo => "tab.action.undo",
            AuditAction::TabActionUndoComplete => "tab.action.undo.complete",
            AuditAction::ScheduleAdd => "schedule.add",
            AuditAction::ScheduleRemove => "schedule.remove",
            AuditAction::SchedulePause => "schedule.pause",
            AuditAction::ScheduleResume => "schedule.resume",
            AuditAction::ScheduleSkip => "schedule.skip",
            AuditAction::ScheduleTrigger => "schedule.trigger",
            AuditAction::LimitResume => "resume.limit",
            AuditAction::ProjectTrust => "project.trust",
            AuditAction::ProjectTrustDenied => "project.trust_denied",
            AuditAction::ProjectUntrust => "project.untrust",
            AuditAction::ProjectTerminalTrust => "project.terminal_trust",
            AuditAction::ProjectTerminalUntrust => "project.terminal_untrust",
            AuditAction::ProjectSetup => "project.setup",
            AuditAction::ProjectTeardown => "project.teardown",
            AuditAction::ProjectCreate => "project.create",
            AuditAction::WorktreeCreate => "worktree.create",
            AuditAction::FolderPick => "folder.pick",
            AuditAction::SkillToggle => "skill.toggle",
            AuditAction::SkillPublish => "skill.publish",
            AuditAction::LocalImport => "local.import",
            AuditAction::McpSync => "mcp.sync",
            AuditAction::McpRestore => "mcp.restore",
            AuditAction::OpenBrowserInstall => "openbrowser.install",
            AuditAction::HarnessLogin => "harness.login",
            AuditAction::HarnessInstall => "harness.install",
            AuditAction::FileWrite => "file.write",
            AuditAction::FileCreate => "file.create",
            AuditAction::FileDelete => "file.delete",
            AuditAction::RemotePair => "remote.pair",
            AuditAction::RemoteRevoke => "remote.revoke",
            AuditAction::SpeechTranscribe => "speech.transcribe",
        }
    }

    /// The scope is a property of the action, so a row cannot claim one scope
    /// while recording an action that belongs to another.
    pub fn scope(self) -> &'static str {
        match self {
            AuditAction::GrantMint
            | AuditAction::GrantRenew
            | AuditAction::GrantRevoke
            | AuditAction::QueueClear
            | AuditAction::ThreadFork
            | AuditAction::ScheduleAdd
            | AuditAction::ScheduleRemove
            | AuditAction::SchedulePause
            | AuditAction::ScheduleResume
            | AuditAction::ScheduleSkip
            | AuditAction::SnippetAdd
            | AuditAction::SnippetRemove
            | AuditAction::ProjectTrust
            | AuditAction::ProjectTrustDenied
            | AuditAction::ProjectUntrust
            | AuditAction::ProjectTerminalTrust
            | AuditAction::ProjectTerminalUntrust
            | AuditAction::ProjectSetup
            | AuditAction::ProjectTeardown => ADMIN_SCOPE,
            AuditAction::ProjectCreate | AuditAction::WorktreeCreate | AuditAction::FolderPick => {
                OPERATE_SCOPE
            }
            AuditAction::TurnSubmit | AuditAction::ScheduleTrigger | AuditAction::LimitResume => {
                OPERATE_SCOPE
            }
            AuditAction::ApprovalDecide
            | AuditAction::QuestionAnswer
            | AuditAction::QuestionCancel => APPROVE_SCOPE,
            AuditAction::GitCommit
            | AuditAction::GitPush
            | AuditAction::GitPr
            | AuditAction::GitReview
            | AuditAction::GitMerge
            | AuditAction::GitSwitch => GIT_SCOPE,
            AuditAction::SettingsWrite | AuditAction::HarnessLogin => SETTINGS_SCOPE,
            AuditAction::RemotePair | AuditAction::RemoteRevoke => SETTINGS_SCOPE,
            AuditAction::OrchestrationStart | AuditAction::OrchestrationStartRequest => {
                ORCHESTRATE_SCOPE
            }
            AuditAction::OrchestrationSettle => ADMIN_SCOPE,
            AuditAction::MemoryAdd
            | AuditAction::MemoryRemove
            | AuditAction::MemoryClear
            | AuditAction::SkillToggle => SETTINGS_SCOPE,
            AuditAction::TurnSubmitRequest
            | AuditAction::TurnSteer
            | AuditAction::TurnInterrupt
            | AuditAction::QueueAdd
            | AuditAction::QueueDelete
            | AuditAction::QueueEdit => OPERATE_SCOPE,
            AuditAction::ThreadCreate
            | AuditAction::ThreadConfig
            | AuditAction::ThreadPermission
            | AuditAction::ThreadGoal
            | AuditAction::ThreadArchive
            | AuditAction::ThreadUnarchive
            | AuditAction::ThreadDelete
            | AuditAction::TaskStart
            | AuditAction::WorkerKeepOpen
            | AuditAction::ReviewNoteAdd
            | AuditAction::ReviewNoteDelete
            | AuditAction::ReviewNoteSend
            | AuditAction::PtyOpen
            | AuditAction::PtyWrite
            | AuditAction::PtyClose
            | AuditAction::AttachmentStage => OPERATE_SCOPE,
            AuditAction::TabMetadataRead | AuditAction::TabSnapshotRead => READ_SCOPE,
            AuditAction::TabGrantCreate | AuditAction::TabGrantRevoke => SETTINGS_SCOPE,
            AuditAction::TabAction
            | AuditAction::TabActionComplete
            | AuditAction::TabActionUndo
            | AuditAction::TabActionUndoComplete
            | AuditAction::LocalImport
            | AuditAction::McpSync
            | AuditAction::McpRestore
            | AuditAction::SkillPublish
            | AuditAction::OpenBrowserInstall
            | AuditAction::HarnessInstall
            | AuditAction::FileWrite
            | AuditAction::FileCreate
            | AuditAction::FileDelete
            | AuditAction::SpeechTranscribe => OPERATE_SCOPE,
        }
    }
}

/// The confirmation follows the actor: the local human typed it at the host,
/// the engine or TUI acted inside the host session, and MCP acted through its
/// spawner.
pub fn confirmation_for(actor: &str) -> &'static str {
    match actor {
        HOST_TERMINAL_ACTOR => HOST_TERMINAL_CONFIRMATION,
        LOCAL_CLI_ACTOR => LOCAL_CLI_CONFIRMATION,
        MCP_STDIO_ACTOR => MCP_STDIO_CONFIRMATION,
        MCP_HTTP_ACTOR => MCP_HTTP_CONFIRMATION,
        REMOTE_ACTOR => REMOTE_CONFIRMATION,
        SCHEDULER_ACTOR => SCHEDULER_CONFIRMATION,
        _ => HOST_SESSION_CONFIRMATION,
    }
}

pub fn payload_digest(value: &Value) -> Result<String> {
    let bytes = serde_json::to_vec(value)?;
    let digest = Sha256::digest(&bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn event(
    actor: &str,
    environment: &str,
    target: Option<&str>,
    thread_id: Option<&str>,
    action: AuditAction,
    payload: &Value,
) -> Result<NewAuditEvent> {
    event_with_result(actor, environment, target, thread_id, action, payload, "ok")
}

pub fn event_with_result(
    actor: &str,
    environment: &str,
    target: Option<&str>,
    thread_id: Option<&str>,
    action: AuditAction,
    payload: &Value,
    result: &str,
) -> Result<NewAuditEvent> {
    event_with_result_and_metadata(
        actor,
        environment,
        target,
        thread_id,
        action,
        payload,
        result,
        None,
    )
}

/// An event with a readable result and a readable metadata document stored
/// beside the payload digest. Metadata holds only non-sensitive fields the
/// operator may read back; the payload itself stays digested.
#[allow(clippy::too_many_arguments)]
pub fn event_with_result_and_metadata(
    actor: &str,
    environment: &str,
    target: Option<&str>,
    thread_id: Option<&str>,
    action: AuditAction,
    payload: &Value,
    result: &str,
    metadata: Option<&Value>,
) -> Result<NewAuditEvent> {
    Ok(NewAuditEvent {
        actor: actor.to_string(),
        environment: environment.to_string(),
        target: target.map(str::to_string),
        thread_id: thread_id.map(str::to_string),
        action: action.as_str().to_string(),
        scope: action.scope().to_string(),
        confirmation: confirmation_for(actor).to_string(),
        payload_digest: payload_digest(payload)?,
        result: result.to_string(),
        retention: DURABLE_RETENTION.to_string(),
        metadata: metadata.map(serde_json::to_string).transpose()?,
    })
}

/// A request made by a paired client. The actor is the grant id, and the
/// confirmation names the socket grant rather than the host session.
pub fn grant_event(
    actor: &str,
    environment: &str,
    target: Option<&str>,
    thread_id: Option<&str>,
    action: AuditAction,
    payload: &Value,
) -> Result<NewAuditEvent> {
    let mut event = event(actor, environment, target, thread_id, action, payload)?;
    event.confirmation = SOCKET_GRANT_CONFIRMATION.to_string();
    Ok(event)
}

/// A grant event whose readable result is the operation outcome rather than
/// a flat `ok`.
pub fn grant_event_with_result(
    actor: &str,
    environment: &str,
    target: Option<&str>,
    thread_id: Option<&str>,
    action: AuditAction,
    payload: &Value,
    result: &str,
) -> Result<NewAuditEvent> {
    grant_event_with_result_and_metadata(
        actor,
        environment,
        target,
        thread_id,
        action,
        payload,
        result,
        None,
    )
}

/// A grant event whose readable result and metadata describe the operation
/// outcome rather than a flat `ok` and a digest alone.
#[allow(clippy::too_many_arguments)]
pub fn grant_event_with_result_and_metadata(
    actor: &str,
    environment: &str,
    target: Option<&str>,
    thread_id: Option<&str>,
    action: AuditAction,
    payload: &Value,
    result: &str,
    metadata: Option<&Value>,
) -> Result<NewAuditEvent> {
    let mut event = event_with_result_and_metadata(
        actor,
        environment,
        target,
        thread_id,
        action,
        payload,
        result,
        metadata,
    )?;
    event.confirmation = SOCKET_GRANT_CONFIRMATION.to_string();
    Ok(event)
}

/// The prompt count and option labels an answer touches. Free-text answers are
/// counted as custom and never written, so a secret typed by the user stays out
/// of the durable log.
/// Why a pending question was dropped. The cause is stored in the audit row's
/// readable result column, because the payload itself is only digested.
pub fn question_cancel_payload(request_id: &str, prompts: usize, cause: &str) -> Value {
    serde_json::json!({
        "request_id": request_id,
        "prompts": prompts,
        "cause": cause,
    })
}

pub fn question_answer_payload(
    request_id: &str,
    questions: &[QuestionPrompt],
    answers: &[QuestionAnswer],
) -> Value {
    let answers = answers
        .iter()
        .map(|answer| {
            let chosen: Vec<&str> = questions
                .iter()
                .find(|prompt| prompt.id == answer.id)
                .map(|prompt| {
                    answer
                        .answers
                        .iter()
                        .filter_map(|value| prompt.option_for_answer(value))
                        .map(|option| option.label.as_str())
                        .collect()
                })
                .unwrap_or_default();
            serde_json::json!({
                "prompt_id": answer.id,
                "answers": answer.answers.len(),
                "options": chosen,
                "custom": answer.answers.len() > chosen.len(),
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "request_id": request_id,
        "prompts": questions.len(),
        "answers": answers,
    })
}

pub fn list(store: &BatonStore, limit: usize) -> Result<Vec<AuditEventRow>> {
    store.list_audit_events(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_digest_ignores_object_key_order() {
        let first = serde_json::json!({"b": 2, "a": 1});
        let second = serde_json::json!({"a": 1, "b": 2});
        let digest = payload_digest(&first).unwrap();
        assert_eq!(digest, payload_digest(&second).unwrap());
        assert_eq!(digest.len(), 64);
        assert!(digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[test]
    fn question_payload_keeps_options_and_counts_custom_text() {
        let questions = vec![
            QuestionPrompt {
                id: "language".into(),
                header: "Language".into(),
                question: "Which language?".into(),
                options: vec![
                    crate::types::QuestionOption {
                        id: String::new(),
                        label: "Rust".into(),
                        description: String::new(),
                    },
                    crate::types::QuestionOption {
                        id: String::new(),
                        label: "Go".into(),
                        description: String::new(),
                    },
                ],
                allow_custom: false,
                multi_select: false,
                max_selections: None,
                secret: false,
                single_line: false,
            },
            QuestionPrompt {
                id: "note".into(),
                header: "Note".into(),
                question: "Anything else?".into(),
                options: Vec::new(),
                allow_custom: true,
                multi_select: false,
                max_selections: None,
                secret: true,
                single_line: false,
            },
        ];
        let answers = vec![
            QuestionAnswer {
                id: "language".into(),
                answers: vec!["Rust".into()],
            },
            QuestionAnswer {
                id: "note".into(),
                answers: vec!["a secret".into()],
            },
        ];
        let payload = question_answer_payload("req-1", &questions, &answers);
        assert_eq!(payload["request_id"], "req-1");
        assert_eq!(payload["prompts"], 2);
        assert_eq!(payload["answers"][0]["options"][0], "Rust");
        assert_eq!(payload["answers"][0]["custom"], false);
        assert_eq!(
            payload["answers"][1]["options"].as_array().unwrap().len(),
            0
        );
        assert_eq!(payload["answers"][1]["custom"], true);
        assert!(!payload.to_string().contains("a secret"));
    }

    #[test]
    fn question_cancel_payload_names_the_cause_and_stays_readable() {
        let payload = question_cancel_payload("req-1", 2, "turnEnded");
        assert_eq!(payload["request_id"], "req-1");
        assert_eq!(payload["prompts"], 2);
        assert_eq!(payload["cause"], "turnEnded");
        assert_eq!(AuditAction::QuestionCancel.as_str(), "question.cancel");
        assert_eq!(AuditAction::QuestionCancel.scope(), APPROVE_SCOPE);
    }

    #[test]
    fn question_answer_payload_records_the_label_for_an_option_id() {
        let mut prompt = QuestionPrompt {
            id: "language".into(),
            header: "Language".into(),
            question: "Which language?".into(),
            options: vec![
                crate::types::QuestionOption {
                    id: String::new(),
                    label: "Rust".into(),
                    description: String::new(),
                },
                crate::types::QuestionOption {
                    id: String::new(),
                    label: "Go".into(),
                    description: String::new(),
                },
            ],
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        };
        prompt.assign_option_ids();
        let answers = vec![QuestionAnswer {
            id: "language".into(),
            answers: vec!["option-1".into()],
        }];
        let payload = question_answer_payload("req-1", &[prompt], &answers);
        assert_eq!(payload["answers"][0]["options"][0], "Go");
        assert_eq!(payload["answers"][0]["custom"], false);
        assert!(!payload.to_string().contains("option-1"));
    }

    #[test]
    fn every_action_maps_to_its_scope() {
        assert_eq!(AuditAction::GrantMint.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::GrantRenew.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::GrantRevoke.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::QueueClear.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::ThreadFork.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::TurnSubmit.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::ApprovalDecide.scope(), APPROVE_SCOPE);
        assert_eq!(AuditAction::QuestionAnswer.scope(), APPROVE_SCOPE);
        assert_eq!(AuditAction::GitCommit.scope(), GIT_SCOPE);
        assert_eq!(AuditAction::GitPush.scope(), GIT_SCOPE);
        assert_eq!(AuditAction::GitPr.scope(), GIT_SCOPE);
        assert_eq!(AuditAction::GitReview.scope(), GIT_SCOPE);
        assert_eq!(AuditAction::GitMerge.scope(), GIT_SCOPE);
        assert_eq!(AuditAction::GitSwitch.scope(), GIT_SCOPE);
        assert_eq!(AuditAction::SettingsWrite.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::OrchestrationStart.scope(), ORCHESTRATE_SCOPE);
        assert_eq!(
            AuditAction::OrchestrationStartRequest.scope(),
            ORCHESTRATE_SCOPE
        );
        assert_eq!(AuditAction::OrchestrationSettle.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::MemoryAdd.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::MemoryRemove.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::MemoryClear.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::TurnSubmitRequest.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::ScheduleTrigger.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::LimitResume.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::ScheduleSkip.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::ScheduleSkip.as_str(), "schedule.skip");
        assert_eq!(AuditAction::QueueAdd.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::QueueAdd.as_str(), "queue.add");
        assert_eq!(AuditAction::QueueDelete.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::QueueDelete.as_str(), "queue.delete");
        assert_eq!(AuditAction::WorkerKeepOpen.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::WorkerKeepOpen.as_str(), "worker.keep_open");
        assert_eq!(AuditAction::QueueEdit.scope(), OPERATE_SCOPE);
        assert_eq!(AuditAction::QueueEdit.as_str(), "queue.edit");
        assert_eq!(AuditAction::SkillToggle.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::SkillToggle.as_str(), "skill.toggle");
        assert_eq!(AuditAction::ScheduleAdd.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::ScheduleRemove.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::ProjectTrust.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::ProjectUntrust.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::ProjectTerminalTrust.scope(), ADMIN_SCOPE);
        assert_eq!(
            AuditAction::ProjectTerminalTrust.as_str(),
            "project.terminal_trust"
        );
        assert_eq!(AuditAction::ProjectTerminalUntrust.scope(), ADMIN_SCOPE);
        assert_eq!(
            AuditAction::ProjectTerminalUntrust.as_str(),
            "project.terminal_untrust"
        );
        assert_eq!(AuditAction::ProjectSetup.scope(), ADMIN_SCOPE);
        assert_eq!(AuditAction::RemotePair.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::RemotePair.as_str(), "remote.pair");
        assert_eq!(AuditAction::RemoteRevoke.scope(), SETTINGS_SCOPE);
        assert_eq!(AuditAction::RemoteRevoke.as_str(), "remote.revoke");
        assert_eq!(confirmation_for(REMOTE_ACTOR), REMOTE_CONFIRMATION);
    }

    #[test]
    fn every_actor_maps_to_its_confirmation() {
        assert_eq!(
            confirmation_for(HOST_TERMINAL_ACTOR),
            HOST_TERMINAL_CONFIRMATION
        );
        assert_eq!(confirmation_for(LOCAL_CLI_ACTOR), LOCAL_CLI_CONFIRMATION);
        assert_eq!(confirmation_for(MCP_STDIO_ACTOR), MCP_STDIO_CONFIRMATION);
        assert_eq!(confirmation_for(MCP_HTTP_ACTOR), MCP_HTTP_CONFIRMATION);
        assert_eq!(
            confirmation_for(HOST_ENGINE_ACTOR),
            HOST_SESSION_CONFIRMATION
        );
        assert_eq!(confirmation_for(TUI_ACTOR), HOST_SESSION_CONFIRMATION);
        assert_eq!(confirmation_for(SCHEDULER_ACTOR), SCHEDULER_CONFIRMATION);
    }

    #[test]
    fn event_carries_the_action_scope_and_retention() {
        let event = event(
            HOST_TERMINAL_ACTOR,
            "installation",
            Some("grant"),
            Some("thread"),
            AuditAction::GrantMint,
            &serde_json::json!({"grant_id": "grant"}),
        )
        .unwrap();
        assert_eq!(event.actor, HOST_TERMINAL_ACTOR);
        assert_eq!(event.environment, "installation");
        assert_eq!(event.target.as_deref(), Some("grant"));
        assert_eq!(event.thread_id.as_deref(), Some("thread"));
        assert_eq!(event.action, "grant.mint");
        assert_eq!(event.scope, "admin");
        assert_eq!(event.confirmation, "host_terminal");
        assert_eq!(event.result, "ok");
        assert_eq!(event.retention, DURABLE_RETENTION);
        assert_eq!(event.payload_digest.len(), 64);
        assert_eq!(AuditAction::GrantRenew.as_str(), "grant.renew");
        assert_eq!(AuditAction::TurnSubmit.as_str(), "turn.submit");
        assert_eq!(AuditAction::ApprovalDecide.as_str(), "approval.decide");
        assert_eq!(AuditAction::QuestionAnswer.as_str(), "question.answer");
        assert_eq!(AuditAction::GitCommit.as_str(), "git.commit");
        assert_eq!(AuditAction::GitMerge.as_str(), "git.merge");
        assert_eq!(AuditAction::GitSwitch.as_str(), "git.switch");
        assert_eq!(AuditAction::SettingsWrite.as_str(), "settings.write");
        assert_eq!(
            AuditAction::OrchestrationStart.as_str(),
            "orchestration.start"
        );
        assert_eq!(
            AuditAction::OrchestrationStartRequest.as_str(),
            "orchestration.start_request"
        );
        assert_eq!(
            AuditAction::OrchestrationSettle.as_str(),
            "orchestration.settle"
        );
        assert_eq!(AuditAction::MemoryAdd.as_str(), "memory.add");
        assert_eq!(
            AuditAction::TurnSubmitRequest.as_str(),
            "turn.submit_request"
        );
        assert_eq!(AuditAction::QueueClear.as_str(), "queue.clear");
        assert_eq!(AuditAction::ThreadFork.as_str(), "thread.fork");
    }

    #[test]
    fn speech_transcribe_maps_to_the_operate_scope() {
        assert_eq!(AuditAction::SpeechTranscribe.as_str(), "speech.transcribe");
        assert_eq!(AuditAction::SpeechTranscribe.scope(), OPERATE_SCOPE);
    }
}
