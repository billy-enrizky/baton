use crate::types::ProviderId;

#[derive(Debug)]
struct Mention {
    start: usize,
    end: usize,
    name: String,
}

/// Byte ranges of the prompt lines that carry a Markdown blockquote marker:
/// up to three leading spaces then `>`. A quoted reply pasted above a
/// question keeps a skill name inside the quote from dispatching the skill.
fn blockquote_line_ranges(prompt: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut line_start = 0usize;
    for line in prompt.split_inclusive('\n') {
        let body = line
            .strip_suffix('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .unwrap_or(line);
        if blockquote_line(body) {
            ranges.push((line_start, line_start + line.len()));
        }
        line_start += line.len();
    }
    ranges
}

fn blockquote_line(line: &str) -> bool {
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    spaces <= 3 && line.as_bytes().get(spaces) == Some(&b'>')
}

fn known_mentions(prompt: &str, known: &[String]) -> Vec<Mention> {
    let characters = prompt.char_indices().collect::<Vec<_>>();
    let blockquoted = blockquote_line_ranges(prompt);
    let mut blockquote_index = 0usize;
    let mut mentions = Vec::new();
    for (index, (byte, character)) in characters.iter().enumerate() {
        if *character != '$' {
            continue;
        }
        while blockquote_index < blockquoted.len() && blockquoted[blockquote_index].1 <= *byte {
            blockquote_index += 1;
        }
        if blockquoted
            .get(blockquote_index)
            .is_some_and(|&(start, end)| *byte >= start && *byte < end)
        {
            continue;
        }
        if index > 0 && !characters[index - 1].1.is_whitespace() {
            continue;
        }
        let name_start = index + 1;
        let Some((_, first)) = characters.get(name_start) else {
            continue;
        };
        if !first.is_ascii_alphanumeric() {
            continue;
        }
        let mut name_end = name_start + 1;
        while let Some((_, character)) = characters.get(name_end) {
            if character.is_ascii_alphanumeric() || matches!(character, ':' | '_' | '-') {
                name_end += 1;
            } else {
                break;
            }
        }
        if let Some((_, next)) = characters.get(name_end) {
            if !next.is_whitespace() {
                continue;
            }
        }
        let name_end_byte = characters
            .get(name_end)
            .map(|(byte, _)| *byte)
            .unwrap_or(prompt.len());
        let name = &prompt[characters[name_start].0..name_end_byte];
        if !name
            .chars()
            .any(|character| character.is_ascii_alphabetic())
        {
            continue;
        }
        if known.iter().any(|known| known == name) {
            mentions.push(Mention {
                start: characters[index].0,
                end: name_end_byte,
                name: name.to_string(),
            });
        }
    }
    mentions
}

pub fn rewrite_claude_prompt(prompt: &str, known: &[String]) -> String {
    rewrite_claude_prompt_from(prompt, known, 0)
}

pub fn rewrite_claude_prompt_from(prompt: &str, known: &[String], mentions_from: usize) -> String {
    let Some(last) = known_mentions(prompt, known)
        .into_iter()
        .rev()
        .find(|mention| mention.start >= mentions_from)
    else {
        return prompt.to_string();
    };
    let before = prompt[..last.start].trim_end();
    let after = prompt[last.end..].trim_start();
    let arguments = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) if prompt[..last.start].ends_with('\n') => {
            format!("{before}\n{after}")
        }
        (false, false) => format!("{before} {after}"),
    };
    if arguments.is_empty() {
        format!("/{}", last.name)
    } else {
        format!("/{} {arguments}", last.name)
    }
}

pub fn prompt_for_provider_from(
    provider: ProviderId,
    prompt: &str,
    current_message: Option<&str>,
) -> String {
    prompt_for_provider_from_in(provider, prompt, current_message, std::path::Path::new(""))
}

pub fn prompt_for_provider_from_in(
    provider: ProviderId,
    prompt: &str,
    current_message: Option<&str>,
    cwd: &std::path::Path,
) -> String {
    let mentions_from = current_message
        .and_then(|text| prompt.rfind(text))
        .unwrap_or(0);
    prompt_for_provider_at(provider, prompt, mentions_from, cwd)
}

/// Rewrites a Claude mention at or after a caller-computed byte offset. A
/// prompt with a protected prefix, such as a role contract before a task,
/// passes the prefix length so only the task text can dispatch a skill.
pub fn prompt_for_provider_at(
    provider: ProviderId,
    prompt: &str,
    mentions_from: usize,
    cwd: &std::path::Path,
) -> String {
    if provider != ProviderId::Claude {
        return prompt.to_string();
    }
    let known = crate::sync::scan_skills_in(cwd)
        .into_iter()
        .filter(|skill| skill.source == "claude")
        .map(|skill| skill.name)
        .collect::<Vec<_>>();
    rewrite_claude_prompt_from(prompt, &known, mentions_from)
}

pub fn prompt_for_provider(provider: ProviderId, prompt: &str) -> String {
    prompt_for_provider_from(provider, prompt, None)
}

/// Builds the one-line goal prefix the TUI, browser submit, queue drain, and
/// schedule triggers put ahead of a prompt. A goal saved before single-line
/// validation may contain newlines; folding them to spaces keeps the `]\n`
/// boundary at the end of the whole prefix so no goal text reads as message.
pub fn goal_prefix(goal: &str) -> String {
    let folded: String = goal
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    format!("[goal: {folded}]\n")
}

/// The message a prompt carries once a goal prefix is removed. A prefix counts
/// only when its goal text is a single line, so literal user text that happens
/// to start with `[goal: ` and spans lines keeps its mentions.
pub fn current_message(prompt: &str) -> &str {
    prompt
        .strip_prefix("[goal: ")
        .and_then(|rest| rest.split_once("]\n"))
        .filter(|(goal, _)| !goal.contains(['\r', '\n']))
        .map(|(_, message)| message)
        .unwrap_or(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_skill(cwd: &std::path::Path, name: &str) {
        let path = cwd.join(".claude").join("skills").join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), "---\nname: test\n---\n").unwrap();
    }

    #[test]
    fn project_skills_are_known_from_the_project_cwd() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "demo");
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, "please $demo this", None, cwd.path()),
            "/demo please this"
        );
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $not-a-project-skill this",
                None,
                cwd.path()
            ),
            "please $not-a-project-skill this"
        );
    }

    #[test]
    fn project_skills_do_not_rewrite_codex_prompts() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "demo");
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Codex, "use $demo", None, cwd.path()),
            "use $demo"
        );
    }

    #[test]
    fn claude_rewrites_a_known_mention_to_a_leading_command() {
        let known = vec!["review".to_string()];
        assert_eq!(
            rewrite_claude_prompt("please $review this change", &known),
            "/review please this change"
        );
        assert_eq!(
            rewrite_claude_prompt("[goal: ship]\n$review this", &known),
            "/review [goal: ship]\nthis"
        );
    }

    #[test]
    fn unknown_mid_word_punctuation_and_digit_only_mentions_are_ignored() {
        let known = vec!["review".to_string(), "123".to_string()];
        assert_eq!(
            rewrite_claude_prompt("please $unknown this", &known),
            "please $unknown this"
        );
        assert_eq!(
            rewrite_claude_prompt("foo$review this", &known),
            "foo$review this"
        );
        assert_eq!(
            rewrite_claude_prompt("please $review, this", &known),
            "please $review, this"
        );
        assert_eq!(
            rewrite_claude_prompt("please $123 this", &known),
            "please $123 this"
        );
    }

    #[test]
    fn blockquoted_skill_mentions_are_not_dispatched() {
        let known = vec!["review".to_string()];
        for quoted in [
            "> $review this reply",
            "   > $review this reply",
            "> > $review this reply",
            ">> $review this reply",
            "> first line\n> please $review this",
            "> $review this reply\r\nplain tail",
        ] {
            assert_eq!(
                rewrite_claude_prompt(quoted, &known),
                quoted,
                "a quoted mention stays literal in {quoted:?}"
            );
        }
    }

    #[test]
    fn a_real_mention_after_a_blockquote_still_dispatches() {
        let known = vec!["review".to_string()];
        let prompt = "> please $review this reply\n\nnow $review the diff";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/review > please $review this reply\n\nnow the diff"
        );
    }

    #[test]
    fn a_blockquoted_mention_does_not_hide_an_earlier_real_mention() {
        let known = vec!["review".to_string()];
        let prompt = "please $review this\n> quoted $review";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/review please this\n> quoted $review"
        );
    }

    #[test]
    fn a_handoff_history_mention_does_not_dispatch_through_a_quoted_current_message() {
        let known = vec!["review".to_string()];
        let prompt = "history $review\n> quoted $review";
        let current_start = prompt.find("> quoted").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(prompt, &known, current_start),
            prompt
        );
    }

    #[test]
    fn a_project_skill_inside_a_blockquote_stays_literal() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "demo");
        let prompt = "> use $demo here\n\nplease fix the build";
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, prompt, None, cwd.path()),
            prompt
        );
        let with_real = "> use $demo here\n\nplease $demo fix the build";
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, with_real, None, cwd.path()),
            "/demo > use $demo here\n\nplease fix the build"
        );
    }

    #[test]
    fn the_last_known_mention_wins_and_earlier_mentions_stay_in_arguments() {
        let known = vec!["alpha".to_string(), "beta".to_string()];
        assert_eq!(
            rewrite_claude_prompt("first $alpha then $beta", &known),
            "/beta first $alpha then"
        );
    }

    #[test]
    fn handoff_history_mentions_before_the_current_message_are_ignored() {
        let known = vec!["old".to_string(), "new".to_string()];
        let prompt = "history $old\ncurrent $new";
        let current_start = prompt.find("current $new").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(prompt, &known, current_start),
            "/new history $old\ncurrent"
        );
    }

    #[test]
    fn a_legacy_multiline_goal_is_folded_into_the_one_line_prefix() {
        let prompt = format!("{}continue", goal_prefix("Ship release\nuse $review later"));
        assert_eq!(current_message(&prompt), "continue");
        let current_start = prompt.find(current_message(&prompt)).unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &["review".to_string()], current_start),
            prompt
        );
    }

    #[test]
    fn literal_goal_like_user_text_keeps_its_mentions() {
        let prompt = "[goal: example\nplease $review this]\ncontinue";
        assert_eq!(current_message(prompt), prompt);
        let current_start = prompt.find(current_message(prompt)).unwrap();
        assert!(
            rewrite_claude_prompt_from(prompt, &["review".to_string()], current_start)
                .starts_with("/review ")
        );
    }

    #[test]
    fn goal_text_mentions_are_not_current_message_mentions() {
        let prompt = format!("{}continue", goal_prefix("use $review when ready"));
        assert_eq!(current_message(&prompt), "continue");
        let current_start = prompt.find(current_message(&prompt)).unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &["review".to_string()], current_start),
            prompt
        );
    }

    #[test]
    fn other_providers_keep_the_prompt_unchanged() {
        assert_eq!(
            prompt_for_provider(ProviderId::Codex, "please $review this"),
            "please $review this"
        );
    }
    #[test]
    fn a_task_offset_keeps_the_role_prefix_out_of_dispatch() {
        let cwd = tempfile::tempdir().unwrap();
        let skill = cwd.path().join(".claude/skills/demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
        let prefix = "Role policy mentions $demo.\n\n";
        let only_role = format!("{prefix}Do the task.");
        assert_eq!(
            prompt_for_provider_at(ProviderId::Claude, &only_role, prefix.len(), cwd.path()),
            only_role
        );
        let with_task = format!("{prefix}Use $demo build the docs.");
        let rewritten =
            prompt_for_provider_at(ProviderId::Claude, &with_task, prefix.len(), cwd.path());
        assert!(rewritten.starts_with("/demo "), "{rewritten}");
        assert!(
            rewritten.contains("Role policy mentions $demo."),
            "{rewritten}"
        );
    }

    #[test]
    fn a_skill_turned_off_in_project_settings_stays_literal() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "overridden-demo");
        let settings = cwd.path().join(".claude").join("settings.json");
        std::fs::write(&settings, r#"{"skillOverrides":{"overridden-demo":"off"}}"#).unwrap();
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $overridden-demo this",
                None,
                cwd.path()
            ),
            "please $overridden-demo this"
        );
        std::fs::write(&settings, r#"{"skillOverrides":{"overridden-demo":"on"}}"#).unwrap();
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $overridden-demo this",
                None,
                cwd.path()
            ),
            "/overridden-demo please this"
        );
    }
}
