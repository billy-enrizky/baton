use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::types::ProviderId;

pub const DEFAULT_HANDOFF_CHAR_BUDGET: usize = 24000;
const PER_MESSAGE_CHAR_LIMIT: usize = 4000;
const HANDOFF_PAGE_SIZE: usize = 64;
const HANDOFF_FETCH_MARGIN: usize = 8192;
const HANDOFF_MAX_FETCH_ROWS: usize = 4096;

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
/// The store-backed inputs of a handoff preview, collected under the caller's
/// store lock. The slow parts (the `git status` scan and skill dispatch) belong
/// to [`preview_from_inputs`] and must run after the lock is released, or a
/// slow `git status` starves every TUI frame that reads the store.
pub struct PreviewInputs {
    pub messages: Vec<HandoffMessage>,
    pub unseen: usize,
    pub omitted: usize,
    pub has_session: bool,
}

/// The newest unseen messages that can fit a handoff, plus the newest user
/// instruction even when it falls outside that window. `omitted` counts real
/// conversation rows the window left behind, so the rendered marker names the
/// whole gap. A bare `/compact` is not conversation and is excluded.
pub struct WindowedMessages {
    pub messages: Vec<HandoffMessage>,
    pub unseen: usize,
    pub omitted: usize,
}

fn handoff_block_cost(text: &str) -> usize {
    text.len().min(PER_MESSAGE_CHAR_LIMIT) + 96
}

fn handoff_message(row: &crate::store::MessageRow, secrets: &[String]) -> HandoffMessage {
    HandoffMessage {
        role: row.role.clone(),
        provider: row.provider.clone(),
        model: row.model.clone(),
        text: crate::redact::redact(&row.text, secrets).into_owned(),
    }
}

/// Loads only the newest unseen rows needed for the budget and the newest
/// instruction. Pages walk backward through the thread index, so a long
/// thread does not materialize every old tool row before the budget is known.
pub fn windowed_messages(
    store: &crate::store::BatonStore,
    thread_id: &str,
    covered_turn: i64,
    secrets: &[String],
    char_budget: Option<usize>,
) -> Result<Option<WindowedMessages>> {
    let (unseen, considered) = store.handoff_message_counts(thread_id, covered_turn)?;
    if unseen == 0 {
        return Ok(None);
    }
    let budget = char_budget.unwrap_or(DEFAULT_HANDOFF_CHAR_BUDGET);
    let fetch_budget = budget.saturating_add(HANDOFF_FETCH_MARGIN);
    let mut rows: Vec<crate::store::MessageRow> = Vec::new();
    let mut loaded_considered = 0usize;
    let mut scanned = 0usize;
    let mut used = 0usize;
    let mut before = i64::MAX;
    'pages: loop {
        let page = store.list_messages_since_turn_before(
            thread_id,
            covered_turn,
            before,
            HANDOFF_PAGE_SIZE,
        )?;
        if page.is_empty() {
            break;
        }
        before = page.first().map(|row| row.id).unwrap_or(0);
        for row in page.into_iter().rev() {
            scanned += 1;
            if row.role == "user" && row.text.trim() == "/compact" {
                if scanned >= HANDOFF_MAX_FETCH_ROWS {
                    break 'pages;
                }
                continue;
            }
            if row.role == "reasoning" {
                if scanned >= HANDOFF_MAX_FETCH_ROWS {
                    break 'pages;
                }
                continue;
            }
            loaded_considered += 1;
            used += handoff_block_cost(&row.text);
            rows.push(row);
            if used >= fetch_budget || scanned >= HANDOFF_MAX_FETCH_ROWS {
                break 'pages;
            }
        }
    }
    if let Some(instruction) = store.latest_handoff_instruction(thread_id, covered_turn)? {
        if !rows.iter().any(|row| row.id == instruction.id) {
            loaded_considered += 1;
            rows.push(instruction);
        }
    }
    rows.sort_by_key(|row| row.id);
    let messages = rows
        .iter()
        .map(|row| handoff_message(row, secrets))
        .collect();
    Ok(Some(WindowedMessages {
        messages,
        unseen,
        omitted: considered.saturating_sub(loaded_considered),
    }))
}

pub fn preview_inputs(
    store: &crate::store::BatonStore,
    thread: &crate::store::ThreadRow,
    provider: ProviderId,
    home: &Path,
) -> Result<Option<PreviewInputs>> {
    let session = crate::provider_runtime::current_session(store, home, thread, provider)?;
    let covered_turn = session.as_ref().map(|row| row.covered_turn).unwrap_or(0);
    let config = crate::config::resolve_config(home, Path::new(&thread.cwd));
    let secret_values = crate::config::redaction_keys(home, &config);
    let secrets = crate::redact::collect(secret_values.iter().map(String::as_str));
    let Some(windowed) = windowed_messages(store, &thread.id, covered_turn, &secrets, None)? else {
        return Ok(None);
    };
    Ok(Some(PreviewInputs {
        messages: windowed.messages,
        unseen: windowed.unseen,
        omitted: windowed.omitted,
        has_session: session.is_some(),
    }))
}

/// Builds the exact payload from inputs collected earlier. Runs without the
/// store lock so a slow `git status` cannot block other store readers.
pub fn preview_from_inputs(
    thread: &crate::store::ThreadRow,
    provider: ProviderId,
    prompt: &str,
    inputs: PreviewInputs,
) -> HandoffPreview {
    let git_status = git_status_summary(Path::new(&thread.cwd), 50);
    let intro = if inputs.has_session {
        RESUME_INTRO
    } else {
        NEW_HARNESS_INTRO
    };
    let handoff = build_handoff_with_intro_and_omitted(
        &thread.cwd,
        &thread.title,
        &inputs.messages,
        git_status.as_deref(),
        None,
        intro,
        inputs.omitted,
    );
    let expanded_prompt =
        crate::assistant_citations::expand_assistant_citations_for_provider(prompt);
    let payload = wrap_prompt_with_handoff(&handoff, &expanded_prompt);
    let payload = crate::skill_dispatch::prompt_for_provider_from_in(
        provider,
        &payload,
        Some(crate::skill_dispatch::current_message(&expanded_prompt)),
        Path::new(&thread.cwd),
    );
    HandoffPreview {
        payload,
        unseen: inputs.unseen,
    }
}

pub fn preview_from_store(
    store: &crate::store::BatonStore,
    thread: &crate::store::ThreadRow,
    provider: ProviderId,
    home: &Path,
    prompt: &str,
) -> Result<Option<HandoffPreview>> {
    let Some(inputs) = preview_inputs(store, thread, provider, home)? else {
        return Ok(None);
    };
    Ok(Some(preview_from_inputs(thread, provider, prompt, inputs)))
}

pub fn build_handoff(
    cwd: &str,
    thread_title: &str,
    messages: &[HandoffMessage],
    git_status: Option<&str>,
    char_budget: Option<usize>,
) -> String {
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
    build_handoff_with_intro_and_omitted(
        cwd,
        thread_title,
        messages,
        git_status,
        char_budget,
        intro,
        0,
    )
}

pub fn build_handoff_with_intro_and_omitted(
    cwd: &str,
    thread_title: &str,
    messages: &[HandoffMessage],
    git_status: Option<&str>,
    char_budget: Option<usize>,
    intro: &str,
    omitted_before: usize,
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
    let fixed_estimate: usize = sections
        .iter()
        .map(|section| section.len() + 1)
        .sum::<usize>()
        + 200;
    let git_len = git_status.map(|status| status.len()).unwrap_or(0);
    let rendered = render_messages(
        messages,
        budget.saturating_sub(fixed_estimate + git_len),
        omitted_before,
    );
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

/// A bare `/compact` is a harness command, not conversation. Replaying it to
/// another harness can compact that harness, so it is never part of a handoff
/// and never takes the budget from the last real instruction.
fn is_compaction_command(message: &HandoffMessage) -> bool {
    message.role == "user" && message.text.trim() == "/compact"
}

fn render_block(message: &HandoffMessage) -> String {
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
        format!(
            "assistant ({}/{})",
            message.provider.as_deref().unwrap_or("?"),
            message.model.as_deref().unwrap_or("?")
        )
    };
    format!("[{speaker}]\n{text}")
}

/// Renders the newest messages that fit, reserving the latest instruction so a
/// long run of replies cannot push the user's last direction out of the
/// handoff.
fn render_messages(messages: &[HandoffMessage], budget: usize, omitted_before: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    let instruction = messages
        .iter()
        .rposition(|message| message.role == "user" && !is_compaction_command(message));
    let mut blocks: Vec<Option<String>> = vec![None; messages.len()];
    let mut used = 0usize;
    let mut included = 0usize;
    if let Some(index) = instruction {
        let block = render_block(&messages[index]);
        used += block.len() + 1;
        blocks[index] = Some(block);
        included += 1;
    }
    for (index, message) in messages.iter().enumerate().rev() {
        if Some(index) == instruction || is_compaction_command(message) {
            continue;
        }
        let block = render_block(message);
        if used + block.len() > budget && included > 0 {
            break;
        }
        used += block.len() + 1;
        blocks[index] = Some(block);
        included += 1;
    }
    let considered = messages
        .iter()
        .filter(|message| !is_compaction_command(message))
        .count()
        .saturating_add(omitted_before);
    let mut lines: Vec<String> = blocks.into_iter().flatten().collect();
    if included < considered {
        lines.insert(
            0,
            format!("[...{} earlier messages omitted]", considered - included),
        );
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
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let capped: Vec<&str> = lines.iter().take(max_lines).copied().collect();
    if capped.is_empty() {
        None
    } else {
        Some(capped.join("\n"))
    }
}

pub fn derive_title(text: &str) -> String {
    let plain = crate::assistant_citations::assistant_citations_to_plain_text(text);
    let first_line = plain.trim().lines().next().unwrap_or("");
    let title: String = first_line.chars().take(80).collect();
    let title = title.trim();
    if title.is_empty() {
        "New thread".to_string()
    } else {
        title.to_string()
    }
}

/// Reads the checked-out branch from the repository's `HEAD` file. Git writes
/// either a direct `HEAD` for a normal checkout or a `.git` gitdir pointer for
/// a linked worktree, so both forms resolve in one or two file reads without
/// starting a process on the tab-switch path.
pub fn git_branch_label(cwd: &Path) -> Option<String> {
    let git_dir = find_git_dir(cwd)?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.strip_prefix("refs/"))
            .unwrap_or(reference);
        return (!name.is_empty()).then(|| name.to_string());
    }
    (!head.is_empty()).then(|| "HEAD".to_string())
}

fn find_git_dir(cwd: &Path) -> Option<std::path::PathBuf> {
    for ancestor in cwd.ancestors() {
        let marker = ancestor.join(".git");
        match std::fs::metadata(&marker) {
            Ok(metadata) if metadata.is_dir() => return Some(marker),
            Ok(metadata) if metadata.is_file() => {
                let contents = std::fs::read_to_string(&marker).ok()?;
                let target = contents.trim().strip_prefix("gitdir:")?.trim();
                let path = Path::new(target);
                return Some(if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    ancestor.join(path)
                });
            }
            _ => {}
        }
    }
    None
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

    fn message(role: &str, text: &str) -> HandoffMessage {
        HandoffMessage {
            role: role.into(),
            provider: None,
            model: None,
            text: text.into(),
        }
    }

    #[test]
    fn only_a_bare_user_compact_is_a_command() {
        assert!(is_compaction_command(&message("user", " /compact ")));
        assert!(!is_compaction_command(&message("assistant", "/compact")));
        assert!(!is_compaction_command(&message("user", "/compact now")));
        assert!(!is_compaction_command(&message(
            "user",
            "run /compact later"
        )));
    }

    #[test]
    fn a_bare_compact_never_takes_the_latest_instruction_slot() {
        let mut messages = vec![
            message("user", "Review the export"),
            message(
                "user",
                &format!("Keep the public API unchanged.\n{}", "x".repeat(1000)),
            ),
        ];
        for index in 0..200 {
            messages.push(message(
                "assistant",
                &format!("reply {index} {}", "x".repeat(400)),
            ));
        }
        messages.push(message("user", "/compact"));

        let rendered = render_messages(&messages, 5_000, 0);
        assert!(
            rendered.contains("Keep the public API unchanged."),
            "{rendered}"
        );
        assert!(!rendered.contains("/compact"), "{rendered}");
        assert!(rendered.contains("earlier messages omitted"), "{rendered}");
        assert!(rendered.len() <= 5_000, "{}", rendered.len());
    }

    #[test]
    fn a_long_reply_tail_does_not_hide_the_latest_instruction() {
        let mut messages = vec![
            message("user", "an older direction"),
            message("user", "the last direction: keep the CLI stable"),
        ];
        for index in 0..50 {
            messages.push(message(
                "assistant",
                &format!("reply {index} {}", "y".repeat(500)),
            ));
        }

        let rendered = render_messages(&messages, 2_000, 0);
        assert!(
            rendered.contains("the last direction: keep the CLI stable"),
            "{rendered}"
        );
        assert!(!rendered.contains("an older direction"), "{rendered}");
        assert!(rendered.contains("earlier messages omitted"), "{rendered}");
    }

    #[test]
    fn a_handoff_without_an_instruction_keeps_the_newest_replies() {
        let messages: Vec<HandoffMessage> = (0..5)
            .map(|index| message("assistant", &format!("reply {index}")))
            .collect();
        let rendered = render_messages(&messages, 30, 0);
        assert!(rendered.contains("reply 4"), "{rendered}");
        assert!(!rendered.contains("reply 0"), "{rendered}");
    }

    #[test]
    fn a_terminal_row_does_not_hide_an_unseen_conversation_row() {
        let (_home, store, thread) = seeded();
        store
            .add_message(
                "thread-handoff",
                3,
                "assistant",
                Some("claude"),
                None,
                "unseen after the shell",
            )
            .unwrap();
        store
            .add_terminal_result("thread-handoff", "printf shell", "exit 0", "shell")
            .unwrap();
        let windowed = windowed_messages(&store, &thread.id, 2, &[], None)
            .unwrap()
            .expect("one unseen conversation row");
        assert_eq!(windowed.unseen, 1);
        assert_eq!(windowed.messages.len(), 1);
        assert_eq!(windowed.messages[0].text, "unseen after the shell");
    }

    #[test]
    fn reasoning_rows_stay_out_of_the_handoff() {
        let (_home, store, thread) = seeded();
        store
            .add_message(
                "thread-handoff",
                3,
                "reasoning",
                Some("claude"),
                None,
                "PRIVATE_REASONING_TOKEN",
            )
            .unwrap();
        store
            .add_message(
                "thread-handoff",
                3,
                "assistant",
                Some("claude"),
                None,
                "the answer",
            )
            .unwrap();
        let windowed = windowed_messages(&store, &thread.id, 2, &[], None)
            .unwrap()
            .expect("one unseen conversation row");
        assert_eq!(windowed.unseen, 1);
        assert_eq!(windowed.messages.len(), 1);
        assert_eq!(windowed.messages[0].text, "the answer");
        let preview = preview_from_inputs(
            &thread,
            ProviderId::Claude,
            "next",
            PreviewInputs {
                messages: windowed.messages,
                unseen: windowed.unseen,
                omitted: windowed.omitted,
                has_session: false,
            },
        );
        assert!(
            !preview.payload.contains("PRIVATE_REASONING_TOKEN"),
            "{}",
            preview.payload
        );
        assert!(preview.payload.contains("the answer"));
    }

    #[test]
    fn a_long_thread_window_keeps_the_latest_instruction_without_loading_every_row() {
        let (_home, store, thread) = seeded();
        for index in 0..2000 {
            store
                .add_message(
                    "thread-handoff",
                    index + 3,
                    "assistant",
                    Some("claude"),
                    None,
                    &format!("reply {index} {}", "z".repeat(800)),
                )
                .unwrap();
        }
        let secrets = crate::redact::collect(["sk-live-abcdef123456"]);
        let windowed = windowed_messages(&store, &thread.id, 0, &secrets, None)
            .unwrap()
            .expect("unseen messages");
        assert_eq!(windowed.unseen, 2002);
        assert!(
            windowed.messages.len() < 60,
            "loaded {} messages",
            windowed.messages.len()
        );
        assert!(windowed.omitted > 0, "{}", windowed.omitted);
        assert!(
            windowed.messages.first().is_some_and(|message| {
                message.role == "user" && message.text.contains("older secret")
            }),
            "the latest instruction must survive outside the window: {:?}",
            windowed.messages.first().map(|message| &message.text)
        );
        assert!(
            windowed
                .messages
                .last()
                .is_some_and(|message| message.text.starts_with("reply 1999")),
            "the newest reply must be present"
        );
        assert!(
            windowed
                .messages
                .iter()
                .all(|message| !message.text.contains("sk-live-abcdef123456")),
            "the window still redacts secrets"
        );

        let payload = build_handoff_with_intro_and_omitted(
            &thread.cwd,
            &thread.title,
            &windowed.messages,
            None,
            None,
            NEW_HARNESS_INTRO,
            windowed.omitted,
        );
        assert!(
            payload.contains("earlier messages omitted"),
            "the window must name the omitted history: {payload}"
        );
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
    fn a_branch_label_comes_from_the_head_file() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/direct-read\n").unwrap();
        assert_eq!(git_branch_label(&repo).as_deref(), Some("direct-read"));
        let nested = repo.join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(git_branch_label(&nested).as_deref(), Some("direct-read"));
        std::fs::write(
            repo.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(git_branch_label(&repo).as_deref(), Some("HEAD"));
        assert!(git_branch_label(home.path()).is_none());
    }

    #[test]
    fn a_linked_worktree_branch_label_comes_from_its_gitdir_pointer() {
        let home = tempfile::tempdir().unwrap();
        let git_dir = home.path().join("main/.git/worktrees/one");
        std::fs::create_dir_all(&git_dir).unwrap();
        let worktree = home.path().join("one");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/feature/one\n").unwrap();
        assert_eq!(git_branch_label(&worktree).as_deref(), Some("feature/one"));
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

    #[test]
    fn a_stale_codex_profile_binding_is_not_trusted_for_coverage() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.json"), "{}").unwrap();
        let store = BatonStore::open(&home.path().join("baton.sqlite")).unwrap();
        let thread = store
            .create_thread_with_id(
                NewThread {
                    title: "binding".into(),
                    cwd: home.path().to_string_lossy().to_string(),
                    provider_key: None,
                    current_provider: ProviderId::Codex,
                    current_model: None,
                },
                "thread-binding".into(),
            )
            .unwrap();
        store
            .add_message(
                "thread-binding",
                1,
                "user",
                Some("codex"),
                None,
                "first question",
            )
            .unwrap();
        store
            .add_message(
                "thread-binding",
                2,
                "assistant",
                Some("codex"),
                None,
                "first answer",
            )
            .unwrap();
        store
            .upsert_provider_session_with_binding(
                "thread-binding",
                ProviderId::Codex,
                "native",
                None,
                None,
                None,
                Some("baton-test-missing-profile"),
                Some("invalid"),
            )
            .unwrap();
        store
            .mark_provider_session_covered("thread-binding", ProviderId::Codex, 2)
            .unwrap();

        let inputs = preview_inputs(&store, &thread, ProviderId::Codex, home.path())
            .unwrap()
            .expect("a stale binding needs a full handoff preview");
        assert_eq!(inputs.unseen, 2);
        assert!(!inputs.has_session, "the stale session is not resumed");
        let preview = preview_from_inputs(&thread, ProviderId::Codex, "next", inputs);
        assert!(preview.payload.contains(NEW_HARNESS_INTRO));
        assert!(preview.payload.contains("first question"));
        assert!(preview.payload.contains("first answer"));

        // The same row matches once the config binds the same native profile
        // (the missing profile file makes both digests "invalid").
        std::fs::write(
            home.path().join("config.json"),
            r#"{"codex":{"codexProfile":"baton-test-missing-profile"}}"#,
        )
        .unwrap();
        assert!(
            preview_inputs(&store, &thread, ProviderId::Codex, home.path())
                .unwrap()
                .is_none(),
            "a matching binding keeps covered turns covered"
        );
    }

    #[test]
    fn derive_title_uses_the_quote_text_not_the_serialized_link() {
        let citation = crate::assistant_citations::AssistantCitation {
            environment_id: "local".into(),
            thread_id: "thread-1".into(),
            message_id: "message-1".into(),
            text: "Use $demo in the parser".into(),
            comment: Some("why?".into()),
            start: 0,
            end: 22,
            prefix: String::new(),
            suffix: String::new(),
        };
        let marker = crate::assistant_citations::serialize_assistant_citation(&citation);
        assert_eq!(
            derive_title(&format!("Explain {marker}")),
            "Explain Use $demo in the parser"
        );
    }
}
