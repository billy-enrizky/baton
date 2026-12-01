use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::types::ProviderId;

pub const DEFAULT_HANDOFF_CHAR_BUDGET: usize = 24000;
const PER_MESSAGE_CHAR_LIMIT: usize = 4000;

pub struct HandoffMessage {
    pub role: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub text: String,
}

pub const NEW_HARNESS_INTRO: &str = "You are continuing an existing task in a new harness. The prior conversation below is your context. Pick up where it left off.";
pub const RESUME_INTRO: &str = "You are resuming this task in your own harness after other harnesses continued it. The messages below happened since your last turn. Pick up where they left off.";

pub struct HandoffPreview {
    pub payload: String,
    pub unseen: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffChoice {
    Send,
    Skip,
    Cancel,
}

pub fn parse_handoff_answer(answer: &str) -> HandoffChoice {
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => HandoffChoice::Send,
        "n" | "no" => HandoffChoice::Skip,
        _ => HandoffChoice::Cancel,
    }
}

/// Builds the exact redacted payload a different harness would receive for
/// this thread, without starting a turn. Returns `None` when every prior turn
/// is already covered by that provider's native session.
pub fn preview_from_store(
    store: &crate::store::BatonStore,
    thread: &crate::store::ThreadRow,
    provider: ProviderId,
    home: &Path,
    prompt: &str,
) -> Result<Option<HandoffPreview>> {
    let prior = store.list_messages(&thread.id)?;
    if prior.is_empty() {
        return Ok(None);
    }
    let session = store.get_provider_session(&thread.id, provider)?;
    let covered_turn = session.as_ref().map(|row| row.covered_turn).unwrap_or(0);
    let unseen: Vec<&crate::store::MessageRow> = prior
        .iter()
        .filter(|message| message.turn > covered_turn)
        .collect();
    if unseen.is_empty() {
        return Ok(None);
    }
    let config = crate::config::resolve_config(home, Path::new(&thread.cwd));
    let secrets = crate::redact::collect(
        config
            .providers
            .values()
            .filter_map(|provider| provider.api_key.as_deref()),
    );
    let messages: Vec<HandoffMessage> = unseen
        .iter()
        .map(|message| HandoffMessage {
            role: message.role.clone(),
            provider: message.provider.clone(),
            model: message.model.clone(),
            text: crate::redact::redact(&message.text, &secrets).into_owned(),
        })
        .collect();
    let git_status = git_status_summary(Path::new(&thread.cwd), 50);
    let intro = if session.is_some() {
        RESUME_INTRO
    } else {
        NEW_HARNESS_INTRO
    };
    let payload = handoff_prompt_with_intro(
        &thread.cwd,
        &thread.title,
        &messages,
        git_status.as_deref(),
        prompt,
        None,
        intro,
    );
    let payload = crate::skill_dispatch::prompt_for_provider_from_in(
        provider,
        &payload,
        Some(crate::skill_dispatch::current_message(prompt)),
        Path::new(&thread.cwd),
    );
    Ok(Some(HandoffPreview {
        payload,
        unseen: unseen.len(),
    }))
}

pub fn build_handoff(cwd: &str, thread_title: &str, messages: &[HandoffMessage], git_status: Option<&str>, char_budget: Option<usize>) -> String {
    build_handoff_with_intro(
        cwd,
        thread_title,
        messages,
        git_status,
        char_budget,
        NEW_HARNESS_INTRO,
    )
}

pub fn build_handoff_with_intro(
    cwd: &str,
    thread_title: &str,
    messages: &[HandoffMessage],
    git_status: Option<&str>,
    char_budget: Option<usize>,
    intro: &str,
) -> String {
    let budget = char_budget.unwrap_or(DEFAULT_HANDOFF_CHAR_BUDGET);
    let mut sections: Vec<String> = Vec::new();
    sections.push("[baton context handoff]".to_string());
    sections.push(intro.to_string());
    sections.push(String::new());
    sections.push("## Project".to_string());
    sections.push(format!("Title: {thread_title}"));
    sections.push(format!("Working directory: {cwd}"));
    sections.push(String::new());
    sections.push("## Prior conversation (oldest first)".to_string());
    let fixed_estimate: usize = sections.iter().map(|section| section.len() + 1).sum::<usize>() + 200;
    let git_len = git_status.map(|status| status.len()).unwrap_or(0);
    let rendered = render_messages(messages, budget.saturating_sub(fixed_estimate + git_len));
    if rendered.is_empty() {
        sections.push("(no prior messages)".to_string());
    } else {
        sections.push(rendered);
    }
    sections.push(String::new());
    sections.push("## Working tree state".to_string());
    match git_status {
        Some(status) if !status.trim().is_empty() => sections.push(status.trim().to_string()),
        _ => sections.push("clean".to_string()),
    }
    sections.push(String::new());
    sections.push("[end handoff]".to_string());
    sections.join("\n")
}

pub fn wrap_prompt_with_handoff(handoff: &str, prompt: &str) -> String {
    format!("{handoff}\n\n---\n\n{prompt}")
}

pub fn handoff_prompt(
    cwd: &str,
    thread_title: &str,
    prior_messages: &[HandoffMessage],
    git_status: Option<&str>,
    prompt: &str,
    char_budget: Option<usize>,
) -> String {
    handoff_prompt_with_intro(
        cwd,
        thread_title,
        prior_messages,
        git_status,
        prompt,
        char_budget,
        NEW_HARNESS_INTRO,
    )
}

pub fn handoff_prompt_with_intro(
    cwd: &str,
    thread_title: &str,
    prior_messages: &[HandoffMessage],
    git_status: Option<&str>,
    prompt: &str,
    char_budget: Option<usize>,
    intro: &str,
) -> String {
    let handoff = build_handoff_with_intro(
        cwd,
        thread_title,
        prior_messages,
        git_status,
        char_budget,
        intro,
    );
    wrap_prompt_with_handoff(&handoff, prompt)
}

fn truncate_at_boundary(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn render_messages(messages: &[HandoffMessage], budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for message in messages.iter().rev() {
        let mut text = message.text.clone();
        if text.len() > PER_MESSAGE_CHAR_LIMIT {
            text = format!(
                "{}\n[...truncated]",
                truncate_at_boundary(&text, PER_MESSAGE_CHAR_LIMIT)
            );
        }
        let speaker = if message.role == "user" {
            "user".to_string()
        } else {
            format!("assistant ({}/{})", message.provider.as_deref().unwrap_or("?"), message.model.as_deref().unwrap_or("?"))
        };
        let block = format!("[{speaker}]\n{text}");
        if used + block.len() > budget && !lines.is_empty() {
            break;
        }
        used += block.len() + 1;
        lines.insert(0, block);
    }
    if lines.len() < messages.len() {
        let omitted = messages.len() - lines.len();
        lines.insert(0, format!("[...{omitted} earlier messages omitted]"));
    }
    lines.join("\n\n")
}

pub fn git_status_summary(cwd: &Path, max_lines: usize) -> Option<String> {
    let output = Command::new("git")
        .args(["status", "--porcelain", "--branch"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let capped: Vec<&str> = lines.iter().take(max_lines).copied().collect();
    if capped.is_empty() {
        None
    } else {
        Some(capped.join("\n"))
    }
}

pub fn derive_title(text: &str) -> String {
    let first_line = text.trim().lines().next().unwrap_or("");
    let title: String = first_line.chars().take(80).collect();
    let title = title.trim();
    if title.is_empty() {
        "New thread".to_string()
    } else {
        title.to_string()
    }
}

pub fn git_branch_label(cwd: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{BatonStore, NewThread};

    fn seeded() -> (tempfile::TempDir, BatonStore, crate::store::ThreadRow) {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"api_key":"sk-live-abcdef123456"}}"#,
        )
        .unwrap();
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread_with_id(
                NewThread {
                    title: "handoff".into(),
                    cwd: home.path().to_string_lossy().to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Claude,
                    current_model: None,
                },
                "thread-handoff".into(),
            )
            .unwrap();
        store
            .add_message(
                "thread-handoff",
                1,
                "user",
                Some("claude"),
                None,
                "older secret sk-live-abcdef123456",
            )
            .unwrap();
        store
            .add_message(
                "thread-handoff",
                2,
                "assistant",
                Some("claude"),
                None,
                "newer secret sk-live-abcdef123456",
            )
            .unwrap();
        store
            .upsert_provider_session_with_profile(
                "thread-handoff",
                ProviderId::Codex,
                "native",
                None,
                None,
                None,
            )
            .unwrap();
        (home, store, thread)
    }

    #[test]
    fn preview_redacts_unseen_turns_and_uses_the_resume_intro() {
        let (home, store, thread) = seeded();
        store
            .mark_provider_session_covered("thread-handoff", ProviderId::Codex, 1)
            .unwrap();
        let preview = preview_from_store(
            &store,
            &thread,
            ProviderId::Codex,
            home.path(),
            "HANDOFF_PROMPT_TOKEN",
        )
        .unwrap()
        .unwrap();
        assert_eq!(preview.unseen, 1);
        assert!(preview.payload.contains("[baton context handoff]"));
        assert!(preview.payload.contains("newer secret"));
        assert!(!preview.payload.contains("older secret"));
        assert!(!preview.payload.contains("sk-live-abcdef123456"));
        assert!(preview.payload.contains("resuming this task"));
        assert_eq!(
            preview.payload.matches("HANDOFF_PROMPT_TOKEN").count(),
            1,
            "{}",
            preview.payload
        );
    }

    #[test]
    fn handoff_answers_are_explicit_and_empty_cancels() {
        assert_eq!(parse_handoff_answer(" y "), HandoffChoice::Send);
        assert_eq!(parse_handoff_answer("YES"), HandoffChoice::Send);
        assert_eq!(parse_handoff_answer("n"), HandoffChoice::Skip);
        assert_eq!(parse_handoff_answer("no"), HandoffChoice::Skip);
        assert_eq!(parse_handoff_answer(""), HandoffChoice::Cancel);
        assert_eq!(parse_handoff_answer("maybe"), HandoffChoice::Cancel);
    }

    #[test]
    fn preview_returns_none_when_every_turn_is_covered() {
        let (home, store, thread) = seeded();
        store
            .mark_provider_session_covered("thread-handoff", ProviderId::Codex, 2)
            .unwrap();
        assert!(preview_from_store(
            &store,
            &thread,
            ProviderId::Codex,
            home.path(),
            "HANDOFF_PROMPT_TOKEN",
        )
        .unwrap()
        .is_none());
    }
}
