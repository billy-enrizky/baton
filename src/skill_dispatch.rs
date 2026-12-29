use crate::types::ProviderId;

/// A Claude skill the composer knows about. `path` is the instructions file
/// inside the skill directory: Claude's Skill tool refuses a
/// `user_invocation_only` skill, so an earlier mention names that file
/// directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchSkill {
    pub name: String,
    pub path: std::path::PathBuf,
    pub user_invocation_only: bool,
}

#[derive(Debug)]
struct Mention {
    /// Byte offset in the prompt. A mention from a citation comment carries the
    /// start of its citation block so it orders after the prose before it.
    start: usize,
    end: usize,
    name: String,
    from_comment: bool,
    ordinal: usize,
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

fn mentions_in_text(
    text: &str,
    known: &[DispatchSkill],
    skip: &[(usize, usize)],
) -> Vec<(usize, usize, String)> {
    let characters = text.char_indices().collect::<Vec<_>>();
    let blockquoted = blockquote_line_ranges(text);
    let mut blockquote_index = 0usize;
    let mut skip_index = 0usize;
    let mut mentions = Vec::new();
    for (index, &(byte, character)) in characters.iter().enumerate() {
        if character != '$' {
            continue;
        }
        while skip_index < skip.len() && skip[skip_index].1 <= byte {
            skip_index += 1;
        }
        if skip
            .get(skip_index)
            .is_some_and(|&(start, end)| byte >= start && byte < end)
        {
            continue;
        }
        while blockquote_index < blockquoted.len() && blockquoted[blockquote_index].1 <= byte {
            blockquote_index += 1;
        }
        if blockquoted
            .get(blockquote_index)
            .is_some_and(|&(start, end)| byte >= start && byte < end)
        {
            continue;
        }
        if index > 0 && !characters[index - 1].1.is_whitespace() {
            continue;
        }
        let name_start = index + 1;
        let Some(&(_, first)) = characters.get(name_start) else {
            continue;
        };
        if !first.is_ascii_alphanumeric() {
            continue;
        }
        let mut name_end = name_start + 1;
        while let Some(&(_, character)) = characters.get(name_end) {
            if character.is_ascii_alphanumeric() || matches!(character, ':' | '_' | '-') {
                name_end += 1;
            } else {
                break;
            }
        }
        if let Some(&(_, next)) = characters.get(name_end) {
            if !next.is_whitespace() {
                continue;
            }
        }
        let name_end_byte = characters
            .get(name_end)
            .map(|&(byte, _)| byte)
            .unwrap_or(text.len());
        let name = &text[characters[name_start].0..name_end_byte];
        if !name
            .chars()
            .any(|character| character.is_ascii_alphabetic())
        {
            continue;
        }
        if known.iter().any(|skill| skill.name == name) {
            mentions.push((byte, name_end_byte, name.to_string()));
        }
    }
    mentions
}

fn known_mentions(prompt: &str, known: &[DispatchSkill]) -> Vec<Mention> {
    let blocks = crate::assistant_citations::collect_expanded_citation_blocks(prompt);
    let ranges = blocks
        .iter()
        .map(|block| (block.start, block.end))
        .collect::<Vec<_>>();
    let mut mentions = mentions_in_text(prompt, known, &ranges)
        .into_iter()
        .map(|(start, end, name)| Mention {
            start,
            end,
            name,
            from_comment: false,
            ordinal: 0,
        })
        .collect::<Vec<_>>();
    // Quoted assistant text is reference material and never dispatches a
    // skill. A comment is the user's own words, so it can.
    let mut ordinal = 0usize;
    for block in &blocks {
        for citation in &block.citations {
            let Some(comment) = citation.comment.as_deref() else {
                continue;
            };
            for (_, _, name) in mentions_in_text(comment, known, &[]) {
                mentions.push(Mention {
                    start: block.start,
                    end: block.end,
                    name,
                    from_comment: true,
                    ordinal,
                });
                ordinal += 1;
            }
        }
    }
    mentions.sort_by_key(|mention| (mention.start, mention.from_comment, mention.ordinal));
    mentions
}

fn annotated_arguments(
    prompt: &str,
    mentions: &[Mention],
    known: &[DispatchSkill],
    annotated: &mut Vec<String>,
    limit: usize,
) -> String {
    let mut output = String::with_capacity(limit);
    let mut cursor = 0usize;
    for mention in mentions {
        if mention.from_comment {
            continue;
        }
        output.push_str(&prompt[cursor..mention.start]);
        match known.iter().find(|skill| skill.name == mention.name) {
            Some(skill)
                if skill.user_invocation_only
                    && !annotated.iter().any(|name| name == &mention.name) =>
            {
                annotated.push(mention.name.clone());
                output.push_str(&format!(
                    "/{} [The user invoked this skill. Follow the instructions at: {}]",
                    skill.name,
                    skill.path.display()
                ));
            }
            _ => output.push_str(&prompt[mention.start..mention.end]),
        }
        cursor = mention.end;
    }
    output.push_str(&prompt[cursor..limit.min(prompt.len())]);
    output
}

pub fn rewrite_claude_prompt(prompt: &str, known: &[DispatchSkill]) -> String {
    rewrite_claude_prompt_from(prompt, known, 0)
}

pub fn rewrite_claude_prompt_from(
    prompt: &str,
    known: &[DispatchSkill],
    mentions_from: usize,
) -> String {
    let mentions = known_mentions(prompt, known)
        .into_iter()
        .filter(|mention| mention.start >= mentions_from)
        .collect::<Vec<_>>();
    let Some(last) = mentions.last() else {
        return prompt.to_string();
    };
    let mut annotated = vec![last.name.clone()];
    // Claude expands only the trailing skill natively. An earlier mention of a
    // `disable-model-invocation` skill or a `user-invocable-only` override is
    // refused by Claude's Skill tool, so name the instructions file directly
    // once, the way T3's `planClaudeSkillDispatch` does.
    if last.from_comment {
        // The citations block is JSON the model reads as reference data, so
        // nothing is spliced out of it: the slash command goes first and the
        // expanded prompt, block included, follows intact.
        let arguments = annotated_arguments(
            prompt,
            &mentions[..mentions.len() - 1],
            known,
            &mut annotated,
            prompt.len(),
        );
        let arguments = arguments.trim();
        return if arguments.is_empty() {
            format!("/{}", last.name)
        } else {
            format!("/{} {arguments}", last.name)
        };
    }
    let before = annotated_arguments(
        prompt,
        &mentions[..mentions.len() - 1],
        known,
        &mut annotated,
        last.start,
    );
    let ends_with_newline = prompt[..last.start].ends_with('\n');
    let before = before.trim_end();
    let after = prompt[last.end..].trim_start();
    let arguments = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) if ends_with_newline => format!("{before}\n{after}"),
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
        .filter(|skill| skill.source == "claude" && !crate::sync::skill_hidden_from_user(skill))
        .map(|skill| DispatchSkill {
            name: skill.name,
            path: crate::sync::skill_file_path(&skill.path),
            user_invocation_only: skill.user_invocation_only,
        })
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

    fn named(names: &[&str]) -> Vec<DispatchSkill> {
        names
            .iter()
            .map(|name| DispatchSkill {
                name: (*name).to_string(),
                path: std::path::PathBuf::from(format!("/skills/{name}/SKILL.md")),
                user_invocation_only: false,
            })
            .collect()
    }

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
        let known = named(&["review"]);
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
        let known = named(&["review", "123"]);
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
        let known = named(&["review"]);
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
        let known = named(&["review"]);
        let prompt = "> please $review this reply\n\nnow $review the diff";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/review > please $review this reply\n\nnow the diff"
        );
    }

    #[test]
    fn a_blockquoted_mention_does_not_hide_an_earlier_real_mention() {
        let known = named(&["review"]);
        let prompt = "please $review this\n> quoted $review";
        assert_eq!(
            rewrite_claude_prompt(prompt, &known),
            "/review please this\n> quoted $review"
        );
    }

    #[test]
    fn a_handoff_history_mention_does_not_dispatch_through_a_quoted_current_message() {
        let known = named(&["review"]);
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
        let known = named(&["alpha", "beta"]);
        assert_eq!(
            rewrite_claude_prompt("first $alpha then $beta", &known),
            "/beta first $alpha then"
        );
    }

    #[test]
    fn handoff_history_mentions_before_the_current_message_are_ignored() {
        let known = named(&["old", "new"]);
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
            rewrite_claude_prompt_from(&prompt, &named(&["review"]), current_start),
            prompt
        );
    }

    #[test]
    fn literal_goal_like_user_text_keeps_its_mentions() {
        let prompt = "[goal: example\nplease $review this]\ncontinue";
        assert_eq!(current_message(prompt), prompt);
        let current_start = prompt.find(current_message(prompt)).unwrap();
        assert!(
            rewrite_claude_prompt_from(prompt, &named(&["review"]), current_start)
                .starts_with("/review ")
        );
    }

    #[test]
    fn goal_text_mentions_are_not_current_message_mentions() {
        let prompt = format!("{}continue", goal_prefix("use $review when ready"));
        assert_eq!(current_message(&prompt), "continue");
        let current_start = prompt.find(current_message(&prompt)).unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &named(&["review"]), current_start),
            prompt
        );
    }

    fn cited_prompt(text: &str, comment: Option<&str>, prose: &str) -> String {
        let citation = crate::assistant_citations::AssistantCitation {
            environment_id: "environment-1".into(),
            thread_id: "thread-1".into(),
            message_id: "message-1".into(),
            text: text.into(),
            comment: comment.map(str::to_string),
            start: 0,
            end: text.encode_utf16().count() as u64,
            prefix: String::new(),
            suffix: String::new(),
        };
        let marker = crate::assistant_citations::serialize_assistant_citation(&citation);
        crate::assistant_citations::expand_assistant_citations_for_provider(&format!(
            "{prose}{marker}"
        ))
    }

    #[test]
    fn a_skill_named_only_in_quoted_assistant_text_does_not_dispatch() {
        let known = named(&["review"]);
        let expanded = cited_prompt("Please run $review on this reply.", None, "What happened? ");
        assert!(
            expanded.contains("Please run $review on this reply."),
            "{expanded}"
        );
        assert_eq!(rewrite_claude_prompt(&expanded, &known), expanded);
    }

    #[test]
    fn a_skill_named_in_a_citation_comment_dispatches_and_keeps_the_block_intact() {
        let known = named(&["review"]);
        let expanded = cited_prompt(
            "Please run $review on this reply.",
            Some("then run $review for me"),
            "What happened? ",
        );
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/review "), "{rewritten}");
        assert!(rewritten.contains("then run $review for me"), "{rewritten}");
        let block_start = expanded
            .find("\n\n<assistant_citations>")
            .expect("expanded prompt carries the citation block");
        assert!(
            rewritten.ends_with(&expanded[block_start..]),
            "the citation JSON stays byte-identical: {rewritten}"
        );
        assert_eq!(
            crate::assistant_citations::collect_expanded_citation_blocks(&rewritten).len(),
            1
        );
    }

    #[test]
    fn a_prose_mention_still_dispatches_next_to_a_citation() {
        let known = named(&["review"]);
        let expanded = cited_prompt("Assistant said $review.", None, "Please $review this. ");
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/review "), "{rewritten}");
        assert!(rewritten.contains("Assistant said $review."), "{rewritten}");
        assert_eq!(
            crate::assistant_citations::collect_expanded_citation_blocks(&rewritten).len(),
            1
        );
    }

    #[test]
    fn a_comment_mention_wins_over_an_earlier_prose_mention() {
        let known = named(&["alpha", "beta"]);
        let expanded = cited_prompt("quoted $alpha", Some("run $beta now"), "do $alpha ");
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/beta "), "{rewritten}");
        assert!(
            rewritten.contains("do $alpha [assistant-quote-1]"),
            "{rewritten}"
        );
    }

    #[test]
    fn a_blockquoted_skill_in_a_comment_stays_literal() {
        let known = named(&["review"]);
        let expanded = cited_prompt("quoted text", Some("> $review was quoted"), "hello ");
        assert_eq!(rewrite_claude_prompt(&expanded, &known), expanded);
    }

    #[test]
    fn a_comment_target_annotates_earlier_user_only_prose_mentions() {
        let known = vec![
            DispatchSkill {
                name: "alpha".to_string(),
                path: std::path::PathBuf::from("/skills/alpha/SKILL.md"),
                user_invocation_only: true,
            },
            DispatchSkill {
                name: "beta".to_string(),
                path: std::path::PathBuf::from("/skills/beta/SKILL.md"),
                user_invocation_only: false,
            },
        ];
        let expanded = cited_prompt("quoted $alpha", Some("$beta please"), "first $alpha then ");
        let rewritten = rewrite_claude_prompt(&expanded, &known);
        assert!(rewritten.starts_with("/beta "), "{rewritten}");
        assert!(
            rewritten.contains(
                "/alpha [The user invoked this skill. Follow the instructions at: /skills/alpha/SKILL.md]"
            ),
            "{rewritten}"
        );
    }

    #[test]
    fn a_comment_mention_inside_handoff_history_stays_literal() {
        let known = named(&["review"]);
        let history = cited_prompt("quoted", Some("$review"), "history ");
        let prompt = format!("{history}\n\ncurrent message");
        let current_start = prompt.find("current message").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(&prompt, &known, current_start),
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

    #[test]
    fn a_skill_marked_user_invocable_false_stays_literal() {
        let cwd = tempfile::tempdir().unwrap();
        let skill = cwd.path().join(".claude/skills/agent-only");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: agent-only\nuser-invocable: false # hide\n---\n",
        )
        .unwrap();
        project_skill(cwd.path(), "user-can-run");
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "please $agent-only this",
                None,
                cwd.path()
            ),
            "please $agent-only this"
        );
        let prompt = "please $agent-only then $user-can-run this";
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, prompt, None, cwd.path()),
            "/user-can-run please $agent-only then this"
        );
    }

    #[test]
    fn a_disable_model_invocation_mention_earlier_than_the_trailing_skill_names_its_file() {
        let cwd = tempfile::tempdir().unwrap();
        let alpha = cwd.path().join(".claude/skills/alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::write(
            alpha.join("SKILL.md"),
            "---\nname: alpha\ndisable-model-invocation: yes\n---\n",
        )
        .unwrap();
        project_skill(cwd.path(), "beta");
        let path = alpha.join("SKILL.md");
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "first $alpha then $beta",
                None,
                cwd.path()
            ),
            format!(
                "/beta first /alpha [The user invoked this skill. Follow the instructions at: {}] then",
                path.display()
            )
        );
        assert_eq!(
            prompt_for_provider_from_in(ProviderId::Claude, "please $alpha now", None, cwd.path()),
            "/alpha please now"
        );
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "first $alpha and $alpha then $beta",
                None,
                cwd.path()
            ),
            format!(
                "/beta first /alpha [The user invoked this skill. Follow the instructions at: {}] and $alpha then",
                path.display()
            )
        );
    }

    #[test]
    fn a_user_invocable_only_override_annotates_an_earlier_mention() {
        let cwd = tempfile::tempdir().unwrap();
        project_skill(cwd.path(), "alpha");
        project_skill(cwd.path(), "beta");
        let settings = cwd.path().join(".claude").join("settings.json");
        std::fs::write(
            &settings,
            r#"{"skillOverrides":{"alpha":"user-invocable-only"}}"#,
        )
        .unwrap();
        let path = cwd.path().join(".claude/skills/alpha/SKILL.md");
        assert_eq!(
            prompt_for_provider_from_in(
                ProviderId::Claude,
                "first $alpha then $beta",
                None,
                cwd.path()
            ),
            format!(
                "/beta first /alpha [The user invoked this skill. Follow the instructions at: {}] then",
                path.display()
            )
        );
    }

    #[test]
    fn a_handoff_history_mention_is_not_annotated() {
        let known = vec![
            DispatchSkill {
                name: "alpha".to_string(),
                path: std::path::PathBuf::from("/skills/alpha/SKILL.md"),
                user_invocation_only: true,
            },
            DispatchSkill {
                name: "beta".to_string(),
                path: std::path::PathBuf::from("/skills/beta/SKILL.md"),
                user_invocation_only: false,
            },
        ];
        let prompt = "history $alpha\ncurrent $beta";
        let current_start = prompt.find("current $beta").unwrap();
        assert_eq!(
            rewrite_claude_prompt_from(prompt, &known, current_start),
            "/beta history $alpha\ncurrent"
        );
    }
}
