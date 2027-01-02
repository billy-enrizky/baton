//! Read-only attach client for a paired local host.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::grants::valid_grant_id;

pub const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);
const PAIRING_PREFIX: &str = "baton://local#";
const STATUS_REQUEST_ID: u64 = 1;
const MESSAGES_REQUEST_ID: u64 = 2;
const SUBMIT_REQUEST_ID: u64 = 3;
const TRUST_REQUEST_ID: u64 = 12;
const TRUST_QUEUE_REQUEST_ID: u64 = 13;
const APPROVALS_REQUEST_ID: u64 = 4;
const RESPOND_REQUEST_ID: u64 = 5;
const QUESTIONS_REQUEST_ID: u64 = 6;
const ANSWER_REQUEST_ID: u64 = 7;
const THREADS_REQUEST_ID: u64 = 8;
const RETRY_REQUEST_ID: u64 = 9;
const QUEUE_REQUEST_ID: u64 = 10;
const QUEUE_DELETE_REQUEST_ID: u64 = 11;

#[derive(Clone, PartialEq, Eq)]
pub struct PairingCredential {
    pub grant_id: String,
    pub secret: String,
}

impl fmt::Debug for PairingCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PairingCredential")
            .field("grant_id", &self.grant_id)
            .field("secret", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachStatus {
    pub scope: String,
    pub threads: u64,
    pub running_turns: u64,
}

impl AttachStatus {
    pub fn from_response(value: &Value) -> Result<AttachStatus> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let scope = result
            .get("scope")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("host response has no scope"))?;
        if !matches!(scope, "host" | "thread") {
            anyhow::bail!("host response has an unknown scope");
        }
        let threads = result
            .get("threads")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow::anyhow!("host response has no thread count"))?;
        let running_turns = result
            .get("running_turns")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow::anyhow!("host response has no running turn count"))?;
        Ok(AttachStatus {
            scope: scope.to_string(),
            threads,
            running_turns,
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "scope": self.scope,
            "threads": self.threads,
            "running_turns": self.running_turns,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteThread {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub provider: String,
    pub running_turns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachThreads {
    pub threads: Vec<RemoteThread>,
}

impl AttachThreads {
    pub fn from_response(value: &Value) -> Result<AttachThreads> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let raw = result
            .get("threads")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("host response has no threads array"))?;
        let mut threads = Vec::with_capacity(raw.len());
        for thread in raw {
            let object = thread
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("host response has a malformed thread"))?;
            let text = |field: &str| {
                object
                    .get(field)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("host thread has no {field}"))
            };
            threads.push(RemoteThread {
                id: text("id")?.to_string(),
                title: text("title")?.to_string(),
                cwd: text("cwd")?.to_string(),
                provider: text("provider")?.to_string(),
                running_turns: object
                    .get("running_turns")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow::anyhow!("host thread has no running turn count"))?,
            });
        }
        Ok(AttachThreads { threads })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "threads": self.threads.iter().map(|thread| json!({
                "id": thread.id,
                "title": thread.title,
                "cwd": thread.cwd,
                "provider": thread.provider,
                "running_turns": thread.running_turns,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn text(&self) -> String {
        if self.threads.is_empty() {
            return "no threads\n".to_string();
        }
        let mut out = format!("{} thread(s)\n", self.threads.len());
        for thread in &self.threads {
            let state = if thread.running_turns > 0 {
                format!("{} running", thread.running_turns)
            } else {
                "idle".to_string()
            };
            out.push_str(&format!(
                "  {}  {}  {}  {}\n    {}\n",
                crate::sanitize::sanitize_single_line(&thread.id[..8.min(thread.id.len())]),
                crate::sanitize::sanitize_single_line(&thread.provider),
                state,
                crate::sanitize::sanitize_single_line(&thread.cwd),
                crate::sanitize::sanitize_single_line(&thread.title),
            ));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachSubmit {
    pub thread_id: String,
    pub accepted: bool,
    pub replayed: bool,
    pub answered: bool,
    pub request_id: Option<String>,
}

impl AttachSubmit {
    pub fn from_response(value: &Value) -> Result<AttachSubmit> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let thread_id = result
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("host response has no thread id"))?
            .to_string();
        let accepted = result
            .get("accepted")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow::anyhow!("host response has no accepted flag"))?;
        let replayed = result
            .get("replayed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let answered = result
            .get("answered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let request_id = result
            .get("request_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(AttachSubmit {
            thread_id,
            accepted,
            replayed,
            answered,
            request_id,
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "thread_id": self.thread_id,
            "accepted": self.accepted,
            "replayed": self.replayed,
            "answered": self.answered,
            "request_id": self.request_id,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachRetry {
    pub thread_id: String,
    pub turn: i64,
    pub accepted: bool,
    pub replayed: bool,
}

impl AttachRetry {
    pub fn from_response(value: &Value) -> Result<AttachRetry> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let thread_id = result
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("host response has no thread id"))?
            .to_string();
        let turn = result
            .get("turn")
            .and_then(Value::as_i64)
            .filter(|turn| *turn >= 1)
            .ok_or_else(|| anyhow::anyhow!("host response has no turn number"))?;
        let accepted = result
            .get("accepted")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow::anyhow!("host response has no accepted flag"))?;
        Ok(AttachRetry {
            thread_id,
            turn,
            accepted,
            replayed: result
                .get("replayed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "thread_id": self.thread_id,
            "turn": self.turn,
            "accepted": self.accepted,
            "retried": true,
            "replayed": self.replayed,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteApprovalChoice {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteApproval {
    pub request_id: String,
    pub thread_id: String,
    pub kind: String,
    pub summary: String,
    pub choices: Vec<RemoteApprovalChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachApprovals {
    pub approvals: Vec<RemoteApproval>,
}

impl AttachApprovals {
    pub fn from_response(value: &Value) -> Result<AttachApprovals> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let raw = result
            .get("approvals")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("host response has no approvals array"))?;
        let mut approvals = Vec::with_capacity(raw.len());
        for approval in raw {
            let object = approval
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("host response has a malformed approval"))?;
            let text = |field: &str| {
                object
                    .get(field)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("host approval has no {field}"))
            };
            let choices = object
                .get("choices")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow::anyhow!("host approval has no choices array"))?
                .iter()
                .map(|choice| {
                    let choice = choice
                        .as_object()
                        .ok_or_else(|| anyhow::anyhow!("host approval has a malformed choice"))?;
                    let field = |name: &str| {
                        choice
                            .get(name)
                            .and_then(Value::as_str)
                            .ok_or_else(|| anyhow::anyhow!("host choice has no {name}"))
                    };
                    Ok(RemoteApprovalChoice {
                        id: field("id")?.to_string(),
                        label: field("label")?.to_string(),
                        kind: field("kind")?.to_string(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            approvals.push(RemoteApproval {
                request_id: text("request_id")?.to_string(),
                thread_id: text("thread_id")?.to_string(),
                kind: text("kind")?.to_string(),
                summary: text("summary")?.to_string(),
                choices,
            });
        }
        Ok(AttachApprovals { approvals })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "approvals": self.approvals.iter().map(|approval| json!({
                "request_id": approval.request_id,
                "thread_id": approval.thread_id,
                "kind": approval.kind,
                "summary": approval.summary,
                "choices": approval.choices.iter().map(|choice| json!({
                    "id": choice.id,
                    "label": choice.label,
                    "kind": choice.kind,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    pub fn text(&self) -> String {
        if self.approvals.is_empty() {
            return "no pending approvals\n".to_string();
        }
        let mut out = format!("{} pending approval(s)\n", self.approvals.len());
        for approval in &self.approvals {
            out.push_str(&format!(
                "  {}  {}  {}\n",
                crate::sanitize::sanitize_single_line(&approval.request_id),
                crate::sanitize::sanitize_single_line(&approval.thread_id),
                crate::sanitize::sanitize_single_line(&approval.kind),
            ));
            out.push_str(&format!(
                "    {}\n",
                crate::sanitize::sanitize_single_line(&approval.summary)
            ));
            let choices = approval
                .choices
                .iter()
                .map(|choice| {
                    format!(
                        "{} ({})",
                        crate::sanitize::sanitize_single_line(&choice.id),
                        crate::sanitize::sanitize_single_line(&choice.label)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("    choices: {choices}\n"));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachAnswer {
    pub request_id: String,
    pub thread_id: String,
    pub choice: String,
    pub decision: String,
    pub replayed: bool,
}

impl AttachAnswer {
    pub fn from_response(value: &Value) -> Result<AttachAnswer> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let field = |name: &str| {
            result
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| anyhow::anyhow!("host response has no {name}"))
        };
        let answered = result
            .get("answered")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow::anyhow!("host response has no answered flag"))?;
        if !answered {
            anyhow::bail!("host did not answer the approval");
        }
        Ok(AttachAnswer {
            request_id: field("request_id")?,
            thread_id: field("thread_id")?,
            choice: field("choice")?,
            decision: field("decision")?,
            replayed: result
                .get("replayed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "request_id": self.request_id,
            "thread_id": self.thread_id,
            "choice": self.choice,
            "decision": self.decision,
            "answered": true,
            "replayed": self.replayed,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteQuestionOption {
    pub id: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteQuestionPrompt {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<RemoteQuestionOption>,
    pub allow_custom: bool,
    pub multi_select: bool,
    /// The most listed options one multi-select answer may carry. An older
    /// host that sends no limit leaves the answer unlimited.
    pub max_selections: Option<usize>,
    pub secret: bool,
    pub single_line: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteQuestion {
    pub request_id: String,
    pub thread_id: String,
    pub questions: Vec<RemoteQuestionPrompt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachQuestions {
    pub questions: Vec<RemoteQuestion>,
}

impl AttachQuestions {
    pub fn from_response(value: &Value) -> Result<AttachQuestions> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let raw = result
            .get("questions")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("host response has no questions array"))?;
        let mut questions = Vec::with_capacity(raw.len());
        for request in raw {
            let object = request
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("host response has a malformed question"))?;
            let text = |field: &str| {
                object
                    .get(field)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("host question has no {field}"))
            };
            let prompts = object
                .get("questions")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow::anyhow!("host question has no prompts array"))?
                .iter()
                .map(|prompt| {
                    let prompt = prompt
                        .as_object()
                        .ok_or_else(|| anyhow::anyhow!("host question has a malformed prompt"))?;
                    let field = |name: &str| {
                        prompt
                            .get(name)
                            .and_then(Value::as_str)
                            .ok_or_else(|| anyhow::anyhow!("host prompt has no {name}"))
                    };
                    let options = prompt
                        .get("options")
                        .and_then(Value::as_array)
                        .ok_or_else(|| anyhow::anyhow!("host prompt has no options array"))?
                        .iter()
                        .map(|option| {
                            let option = option.as_object().ok_or_else(|| {
                                anyhow::anyhow!("host prompt has a malformed option")
                            })?;
                            let field = |name: &str| {
                                option
                                    .get(name)
                                    .and_then(Value::as_str)
                                    .ok_or_else(|| anyhow::anyhow!("host option has no {name}"))
                            };
                            let label = field("label")?;
                            // A host before the option-id change sends no id;
                            // fall back to the label so an older host still
                            // answers by the value it knows.
                            let id = option
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|id| !id.is_empty())
                                .unwrap_or(label)
                                .to_string();
                            Ok(RemoteQuestionOption {
                                id,
                                label: label.to_string(),
                                description: field("description").unwrap_or_default().to_string(),
                            })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    Ok(RemoteQuestionPrompt {
                        id: field("id")?.to_string(),
                        header: field("header")?.to_string(),
                        question: field("question")?.to_string(),
                        options,
                        allow_custom: prompt
                            .get("allow_custom")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        multi_select: prompt
                            .get("multi_select")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        max_selections: prompt
                            .get("max_selections")
                            .and_then(Value::as_u64)
                            .and_then(|value| usize::try_from(value).ok()),
                        secret: prompt
                            .get("secret")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        single_line: prompt
                            .get("single_line")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            questions.push(RemoteQuestion {
                request_id: text("request_id")?.to_string(),
                thread_id: text("thread_id")?.to_string(),
                questions: prompts,
            });
        }
        Ok(AttachQuestions { questions })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "questions": self.questions.iter().map(|request| json!({
                "request_id": request.request_id,
                "thread_id": request.thread_id,
                "questions": request.questions.iter().map(|prompt| json!({
                    "id": prompt.id,
                    "header": prompt.header,
                    "question": prompt.question,
                    "options": prompt.options.iter().map(|option| json!({
                        "id": option.id,
                        "label": option.label,
                        "description": option.description,
                    })).collect::<Vec<_>>(),
                    "allow_custom": prompt.allow_custom,
                    "multi_select": prompt.multi_select,
                    "max_selections": prompt.max_selections,
                    "secret": prompt.secret,
                    "single_line": prompt.single_line,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    pub fn text(&self) -> String {
        if self.questions.is_empty() {
            return "no pending questions
"
            .to_string();
        }
        let mut out = format!(
            "{} pending question(s)
",
            self.questions.len()
        );
        for request in &self.questions {
            out.push_str(&format!(
                "  {}  {}
",
                crate::sanitize::sanitize_single_line(&request.request_id),
                crate::sanitize::sanitize_single_line(&request.thread_id),
            ));
            for prompt in &request.questions {
                out.push_str(&format!(
                    "    [{}] {}: {}
",
                    crate::sanitize::sanitize_single_line(&prompt.id),
                    crate::sanitize::sanitize_single_line(&prompt.header),
                    crate::sanitize::sanitize_single_line(&prompt.question),
                ));
                if !prompt.options.is_empty() {
                    let options = prompt
                        .options
                        .iter()
                        .map(|option| {
                            let label = crate::sanitize::sanitize_single_line(&option.label);
                            let description =
                                crate::sanitize::sanitize_single_line(&option.description);
                            if description.is_empty() {
                                label
                            } else {
                                format!("{label} ({description})")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!(
                        "      options: {options}
"
                    ));
                }
                let mut flags = Vec::new();
                if prompt.multi_select {
                    flags.push("multi-select".to_string());
                }
                if let Some(max) = prompt.max_selections {
                    flags.push(format!("up to {max}"));
                }
                if prompt.allow_custom {
                    flags.push("custom".to_string());
                }
                if prompt.secret {
                    flags.push("secret".to_string());
                }
                if !flags.is_empty() {
                    out.push_str(&format!(
                        "      flags: {}
",
                        flags.join(", ")
                    ));
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachQuestionAnswer {
    pub request_id: String,
    pub thread_id: String,
    pub prompts: u64,
    pub replayed: bool,
}

impl AttachQuestionAnswer {
    pub fn from_response(value: &Value) -> Result<AttachQuestionAnswer> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let field = |name: &str| {
            result
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| anyhow::anyhow!("host response has no {name}"))
        };
        let prompts = result
            .get("prompts")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow::anyhow!("host response has no prompt count"))?;
        let answered = result
            .get("answered")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow::anyhow!("host response has no answered flag"))?;
        if !answered {
            anyhow::bail!("host did not answer the question");
        }
        Ok(AttachQuestionAnswer {
            request_id: field("request_id")?,
            thread_id: field("thread_id")?,
            prompts,
            replayed: result
                .get("replayed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "request_id": self.request_id,
            "thread_id": self.thread_id,
            "prompts": self.prompts,
            "answered": true,
            "replayed": self.replayed,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMessage {
    pub id: i64,
    pub turn: i64,
    pub role: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub text: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLiveMessage {
    pub turn: i64,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachMessages {
    pub thread_id: String,
    pub cursor: i64,
    pub running_turns: u64,
    pub messages: Vec<RemoteMessage>,
    pub live: Option<RemoteLiveMessage>,
}

impl AttachMessages {
    pub fn from_response(value: &Value) -> Result<AttachMessages> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let thread_id = result
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("host response has no thread id"))?
            .to_string();
        let cursor = result
            .get("cursor")
            .and_then(Value::as_i64)
            .filter(|cursor| *cursor >= 0)
            .ok_or_else(|| anyhow::anyhow!("host response has no message cursor"))?;
        let running_turns = result
            .get("running_turns")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow::anyhow!("host response has no running turn count"))?;
        let raw = result
            .get("messages")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("host response has no messages array"))?;
        let mut messages = Vec::with_capacity(raw.len());
        for message in raw {
            let object = message
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("host response has a malformed message"))?;
            let id = object
                .get("id")
                .and_then(Value::as_i64)
                .ok_or_else(|| anyhow::anyhow!("host response message has no id"))?;
            messages.push(RemoteMessage {
                id,
                turn: object.get("turn").and_then(Value::as_i64).unwrap_or(0),
                role: object
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                provider: object
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                model: object
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                text: object
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                created_at: object
                    .get("created_at")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            });
        }
        if messages.iter().any(|message| message.id > cursor) {
            anyhow::bail!("host response cursor is behind its messages");
        }
        let live = result
            .get("live")
            .filter(|live| live.get("streaming").and_then(Value::as_bool) == Some(true))
            .and_then(Value::as_object)
            .map(|live| {
                let field = |name: &str| live.get(name).and_then(Value::as_str).map(str::to_string);
                RemoteLiveMessage {
                    turn: live.get("turn").and_then(Value::as_i64).unwrap_or(0),
                    provider: field("provider"),
                    model: field("model"),
                    text: field("text").unwrap_or_default(),
                }
            });
        Ok(AttachMessages {
            thread_id,
            cursor,
            running_turns,
            messages,
            live,
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "thread_id": self.thread_id,
            "cursor": self.cursor,
            "running_turns": self.running_turns,
            "messages": self.messages.iter().map(|message| json!({
                "id": message.id,
                "turn": message.turn,
                "role": message.role,
                "provider": message.provider,
                "model": message.model,
                "text": message.text,
                "created_at": message.created_at,
            })).collect::<Vec<_>>(),
            "live": self.live.as_ref().map(|live| json!({
                "turn": live.turn,
                "provider": live.provider,
                "model": live.model,
                "text": live.text,
                "streaming": true,
            })),
        })
    }
}

pub fn parse_pairing_url(value: &str) -> Result<PairingCredential> {
    if value.chars().any(char::is_control) {
        anyhow::bail!("pairing URL contains control characters");
    }
    let fragment = value
        .strip_prefix(PAIRING_PREFIX)
        .ok_or_else(|| anyhow::anyhow!("pairing URL must start with {PAIRING_PREFIX}"))?;
    let mut grant_id = None;
    let mut secret = None;
    for field in fragment.split('&') {
        let (key, field_value) = field
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("pairing URL has a field without a value"))?;
        match key {
            "grant" if grant_id.is_none() => grant_id = Some(field_value.to_string()),
            "secret" if secret.is_none() => secret = Some(field_value.to_string()),
            "grant" | "secret" => anyhow::bail!("pairing URL repeats the {key} field"),
            _ => anyhow::bail!("pairing URL has an unknown field"),
        }
    }
    let grant_id = grant_id.ok_or_else(|| anyhow::anyhow!("pairing URL has no grant id"))?;
    let secret = secret.ok_or_else(|| anyhow::anyhow!("pairing URL has no secret"))?;
    if !valid_grant_id(&grant_id) {
        anyhow::bail!("pairing URL has an invalid grant id");
    }
    if secret.len() != 64
        || !secret
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        anyhow::bail!("pairing URL has an invalid secret");
    }
    Ok(PairingCredential { grant_id, secret })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachQueueEntry {
    pub id: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachQueue {
    pub thread_id: String,
    pub entries: Vec<AttachQueueEntry>,
}

impl AttachQueue {
    pub fn from_response(value: &Value) -> Result<AttachQueue> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let thread_id = result
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("host response has no thread id"))?
            .to_string();
        let raw = result
            .get("queue")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("host response has no queue array"))?;
        let mut entries = Vec::with_capacity(raw.len());
        for entry in raw {
            let object = entry
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("host response has a malformed queue entry"))?;
            let id = object
                .get("id")
                .and_then(Value::as_i64)
                .filter(|id| *id > 0)
                .ok_or_else(|| anyhow::anyhow!("host queue entry has no positive id"))?;
            let text = object
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("host queue entry has no text"))?
                .to_string();
            entries.push(AttachQueueEntry { id, text });
        }
        Ok(AttachQueue { thread_id, entries })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "thread_id": self.thread_id,
            "count": self.entries.len(),
            "queue": self.entries.iter().map(|entry| json!({
                "id": entry.id,
                "text": entry.text,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn text(&self) -> String {
        if self.entries.is_empty() {
            return format!(
                "no queued follow-ups for {}\n",
                crate::sanitize::sanitize_single_line(&self.thread_id)
            );
        }
        let mut out = format!("{} queued follow-up(s)\n", self.entries.len());
        for entry in &self.entries {
            out.push_str(&format!(
                "  {}  {}\n",
                entry.id,
                crate::sanitize::sanitize_single_line(&entry.text),
            ));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachQueueDelete {
    pub thread_id: String,
    pub queue_id: i64,
    pub deleted: bool,
    pub replayed: bool,
}

impl AttachQueueDelete {
    pub fn from_response(value: &Value) -> Result<AttachQueueDelete> {
        let result = value
            .get("result")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("host response has no result object"))?;
        let thread_id = result
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("host response has no thread id"))?
            .to_string();
        let queue_id = result
            .get("queue_id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| anyhow::anyhow!("host response has no positive queue id"))?;
        let deleted = result
            .get("deleted")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow::anyhow!("host response has no deleted flag"))?;
        if !deleted {
            anyhow::bail!("host did not delete the queued follow-up");
        }
        Ok(AttachQueueDelete {
            thread_id,
            queue_id,
            deleted,
            replayed: result
                .get("replayed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "schema_version": crate::status::SCHEMA_VERSION,
            "thread_id": self.thread_id,
            "queue_id": self.queue_id,
            "deleted": self.deleted,
            "replayed": self.replayed,
        })
    }
}

fn attach_request_line(
    credential: &PairingCredential,
    command: &str,
    args: Value,
    request_id: u64,
) -> Result<String> {
    let request = json!({
        "v": crate::serve::PROTOCOL_VERSION,
        "kind": "request",
        "id": request_id,
        "command": command,
        "args": args,
        "grant_id": credential.grant_id,
        "secret": credential.secret,
    });
    let mut request_text = serde_json::to_string(&request)?;
    request_text.push('\n');
    Ok(request_text)
}

fn parse_attach_response(response_text: &str, request_id: u64) -> Result<Value> {
    if response_text.trim().is_empty() {
        anyhow::bail!("host closed the connection without a response");
    }
    let response: Value =
        serde_json::from_str(response_text).context("attach response is not JSON")?;
    validate_response(&response, request_id)?;
    Ok(response)
}

#[cfg(unix)]
fn request(
    home: &Path,
    credential: &PairingCredential,
    command: &str,
    args: Value,
    request_id: u64,
    timeout: Duration,
) -> Result<Value> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let path = crate::serve::socket_path(home);
    let mut stream = UnixStream::connect(&path).with_context(|| {
        format!(
            "connect to {}; start the host with baton serve",
            path.display()
        )
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .context("set the attach read timeout")?;
    stream
        .set_write_timeout(Some(timeout))
        .context("set the attach write timeout")?;
    let request_text = attach_request_line(credential, command, args, request_id)?;
    stream
        .write_all(request_text.as_bytes())
        .context("send the attach request")?;
    let mut response_text = String::new();
    BufReader::new(stream)
        .read_line(&mut response_text)
        .context("read the attach response")?;
    parse_attach_response(&response_text, request_id)
}

#[cfg(windows)]
fn request(
    home: &Path,
    credential: &PairingCredential,
    command: &str,
    args: Value,
    request_id: u64,
    timeout: Duration,
) -> Result<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::windows::named_pipe::ClientOptions;

    let pipe = crate::serve::socket_path(home);
    let request_text = attach_request_line(credential, command, args, request_id)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the attach runtime")?;
    runtime.block_on(async move {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut stream = loop {
            match ClientOptions::new().open(&pipe) {
                Ok(stream) => break stream,
                Err(_) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "connect to {}; start the host with baton serve",
                            pipe.display()
                        )
                    });
                }
            }
        };
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::timeout(remaining, async move {
            stream
                .write_all(request_text.as_bytes())
                .await
                .context("send the attach request")?;
            stream.flush().await.context("send the attach request")?;
            let mut reader = BufReader::new(stream);
            let mut response_text = String::new();
            if reader
                .read_line(&mut response_text)
                .await
                .context("read the attach response")?
                == 0
            {
                anyhow::bail!("host closed the connection without a response");
            }
            parse_attach_response(&response_text, request_id)
        })
        .await
        .map_err(|_| anyhow::anyhow!("attach request timed out"))?
    })
}

#[cfg(not(any(unix, windows)))]
fn request(
    _home: &Path,
    _credential: &PairingCredential,
    _command: &str,
    _args: Value,
    _request_id: u64,
    _timeout: Duration,
) -> Result<Value> {
    anyhow::bail!("attach is not supported on this platform")
}

pub fn query_status(
    home: &Path,
    credential: &PairingCredential,
    timeout: Duration,
) -> Result<AttachStatus> {
    let response = request(
        home,
        credential,
        "status",
        Value::Null,
        STATUS_REQUEST_ID,
        timeout,
    )?;
    AttachStatus::from_response(&response)
}

pub fn query_thread_status(
    home: &Path,
    credential: &PairingCredential,
    thread: &str,
    timeout: Duration,
) -> Result<AttachStatus> {
    let response = request(
        home,
        credential,
        "status",
        json!({ "thread": thread }),
        STATUS_REQUEST_ID,
        timeout,
    )?;
    AttachStatus::from_response(&response)
}

pub fn submit(
    home: &Path,
    credential: &PairingCredential,
    thread: &str,
    text: &str,
    idempotency_key: &str,
    timeout: Duration,
) -> Result<AttachSubmit> {
    let response = request(
        home,
        credential,
        "submit",
        json!({
            "thread": thread,
            "text": text,
            "idempotency_key": idempotency_key,
        }),
        SUBMIT_REQUEST_ID,
        timeout,
    )?;
    AttachSubmit::from_response(&response)
}

pub fn trust(
    home: &Path,
    credential: &PairingCredential,
    project: &str,
    timeout: Duration,
) -> Result<serde_json::Value> {
    request(
        home,
        credential,
        "trust",
        json!({ "project": project }),
        TRUST_REQUEST_ID,
        timeout,
    )
}

pub fn request_trust(
    home: &Path,
    credential: &PairingCredential,
    project: &str,
    timeout: Duration,
) -> Result<serde_json::Value> {
    request(
        home,
        credential,
        "trust-request",
        json!({ "project": project }),
        TRUST_QUEUE_REQUEST_ID,
        timeout,
    )
}

pub fn query_approvals(
    home: &Path,
    credential: &PairingCredential,
    thread: Option<&str>,
    timeout: Duration,
) -> Result<AttachApprovals> {
    let args = match thread {
        Some(thread) => json!({ "thread": thread }),
        None => json!({}),
    };
    let response = request(
        home,
        credential,
        "approvals",
        args,
        APPROVALS_REQUEST_ID,
        timeout,
    )?;
    AttachApprovals::from_response(&response)
}

pub fn respond(
    home: &Path,
    credential: &PairingCredential,
    request_id: &str,
    choice: &str,
    idempotency_key: &str,
    timeout: Duration,
) -> Result<AttachAnswer> {
    let response = request(
        home,
        credential,
        "respond",
        json!({
            "request": request_id,
            "choice": choice,
            "idempotency_key": idempotency_key,
        }),
        RESPOND_REQUEST_ID,
        timeout,
    )?;
    AttachAnswer::from_response(&response)
}

pub fn query_questions(
    home: &Path,
    credential: &PairingCredential,
    thread: Option<&str>,
    timeout: Duration,
) -> Result<AttachQuestions> {
    let args = match thread {
        Some(thread) => json!({ "thread": thread }),
        None => json!({}),
    };
    let response = request(
        home,
        credential,
        "questions",
        args,
        QUESTIONS_REQUEST_ID,
        timeout,
    )?;
    AttachQuestions::from_response(&response)
}

pub fn query_queue(
    home: &Path,
    credential: &PairingCredential,
    thread: &str,
    timeout: Duration,
) -> Result<AttachQueue> {
    let response = request(
        home,
        credential,
        "queue",
        json!({ "thread": thread }),
        QUEUE_REQUEST_ID,
        timeout,
    )?;
    AttachQueue::from_response(&response)
}

pub fn delete_queued_message(
    home: &Path,
    credential: &PairingCredential,
    thread: &str,
    queue_id: i64,
    idempotency_key: &str,
    timeout: Duration,
) -> Result<AttachQueueDelete> {
    let response = request(
        home,
        credential,
        "queue-delete",
        json!({
            "thread": thread,
            "id": queue_id,
            "idempotency_key": idempotency_key,
        }),
        QUEUE_DELETE_REQUEST_ID,
        timeout,
    )?;
    AttachQueueDelete::from_response(&response)
}

pub fn answer_questions(
    home: &Path,
    credential: &PairingCredential,
    request_id: &str,
    answers: &Value,
    idempotency_key: &str,
    timeout: Duration,
) -> Result<AttachQuestionAnswer> {
    let response = request(
        home,
        credential,
        "answer",
        json!({
            "request": request_id,
            "answers": answers,
            "idempotency_key": idempotency_key,
        }),
        ANSWER_REQUEST_ID,
        timeout,
    )?;
    AttachQuestionAnswer::from_response(&response)
}

pub fn retry(
    home: &Path,
    credential: &PairingCredential,
    thread: &str,
    turn: i64,
    idempotency_key: &str,
    timeout: Duration,
) -> Result<AttachRetry> {
    let response = request(
        home,
        credential,
        "retry",
        json!({
            "thread": thread,
            "turn": turn,
            "idempotency_key": idempotency_key,
        }),
        RETRY_REQUEST_ID,
        timeout,
    )?;
    AttachRetry::from_response(&response)
}

pub fn query_threads(
    home: &Path,
    credential: &PairingCredential,
    timeout: Duration,
) -> Result<AttachThreads> {
    let response = request(
        home,
        credential,
        "threads",
        Value::Null,
        THREADS_REQUEST_ID,
        timeout,
    )?;
    AttachThreads::from_response(&response)
}

pub fn query_messages(
    home: &Path,
    credential: &PairingCredential,
    thread: &str,
    after: i64,
    limit: usize,
    timeout: Duration,
) -> Result<AttachMessages> {
    let response = request(
        home,
        credential,
        "messages",
        json!({ "thread": thread, "after": after, "limit": limit }),
        MESSAGES_REQUEST_ID,
        timeout,
    )?;
    AttachMessages::from_response(&response)
}

fn validate_response(value: &Value, expected_id: u64) -> Result<()> {
    if value["v"].as_u64() != Some(crate::serve::PROTOCOL_VERSION) {
        anyhow::bail!("host response has an unsupported protocol version");
    }
    if value["kind"].as_str() != Some("response") {
        anyhow::bail!("host response has the wrong message kind");
    }
    if value["id"].as_u64() != Some(expected_id) {
        anyhow::bail!("host response does not match the attach request");
    }
    match value["ok"].as_bool() {
        Some(true) => Ok(()),
        Some(false) => {
            let code = value["error"]["code"].as_str().unwrap_or("host_error");
            let message = value["error"]["message"]
                .as_str()
                .unwrap_or("host refused the attach request");
            anyhow::bail!(
                "host refused attach ({}): {}",
                crate::sanitize::sanitize_terminal_text(code),
                crate::sanitize::sanitize_terminal_text(message)
            )
        }
        None => anyhow::bail!("host response has no ok field"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_request_line_carries_credentials_and_response_parses() {
        let credential = PairingCredential {
            grant_id: "grant-1".to_string(),
            secret: "secret-1".to_string(),
        };
        let line =
            attach_request_line(&credential, "status", Value::Null, STATUS_REQUEST_ID).unwrap();
        let parsed: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(parsed["v"], crate::serve::PROTOCOL_VERSION);
        assert_eq!(parsed["kind"], "request");
        assert_eq!(parsed["id"], STATUS_REQUEST_ID);
        assert_eq!(parsed["command"], "status");
        assert_eq!(parsed["grant_id"], "grant-1");
        assert_eq!(parsed["secret"], "secret-1");

        let ok = json!({
            "v": crate::serve::PROTOCOL_VERSION,
            "kind": "response",
            "id": STATUS_REQUEST_ID,
            "ok": true,
            "result": {"scope": "host", "threads": 1, "running_turns": 0},
        });
        assert!(parse_attach_response(&ok.to_string(), STATUS_REQUEST_ID).is_ok());
        assert!(parse_attach_response("", STATUS_REQUEST_ID).is_err());
        assert!(parse_attach_response(&ok.to_string(), STATUS_REQUEST_ID + 1).is_err());
    }

    #[test]
    fn attach_questions_carry_a_multi_select_cap() {
        let response = json!({
            "result": {
                "questions": [{
                    "request_id": "q-1",
                    "thread_id": "thread-1",
                    "questions": [{
                        "id": "files",
                        "header": "Files",
                        "question": "Which files?",
                        "options": [
                            {"id": "a", "label": "Alpha", "description": ""},
                            {"id": "b", "label": "Beta", "description": ""}
                        ],
                        "allow_custom": false,
                        "multi_select": true,
                        "max_selections": 1,
                        "secret": false,
                        "single_line": false
                    }, {
                        "id": "note",
                        "header": "Note",
                        "question": "Anything else?",
                        "options": [],
                        "allow_custom": true,
                        "multi_select": false,
                        "secret": false,
                        "single_line": false
                    }]
                }]
            }
        });
        let parsed = AttachQuestions::from_response(&response).unwrap();
        assert_eq!(parsed.questions[0].questions[0].max_selections, Some(1));
        assert_eq!(parsed.questions[0].questions[1].max_selections, None);
        let rendered = parsed.json();
        assert_eq!(
            rendered["questions"][0]["questions"][0]["max_selections"],
            1
        );
        assert!(rendered["questions"][0]["questions"][1]["max_selections"].is_null());

        let text = parsed.text();
        assert!(
            text.contains("flags: multi-select, up to 1"),
            "the text output names the cap: {text}"
        );
        assert!(
            text.contains("flags: custom"),
            "an uncapped prompt has no limit flag: {text}"
        );
        assert_eq!(parsed.questions[0].questions[0].max_selections, Some(1));
    }

    #[test]
    fn attach_public_functions_are_cross_platform() {
        // attach.rs is the local-socket client and main.rs compiles it on every
        // target. A public attach function must not be gated to one platform,
        // or the other target loses the whole attach CLI.
        let mut pending_cfg = false;
        for line in include_str!("attach.rs").lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("#[cfg(") {
                pending_cfg = true;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("pub fn ") {
                let name = rest
                    .split(['(', '<'])
                    .next()
                    .unwrap_or(rest)
                    .trim()
                    .to_string();
                assert!(
                    !pending_cfg,
                    "attach::{name} is public and must be available on every platform"
                );
                continue;
            }
            if !trimmed.is_empty() && !trimmed.starts_with("//") {
                pending_cfg = false;
            }
        }
    }
}
