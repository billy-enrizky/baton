//! Whether a harness's predicted next prompt is worth offering.
//!
//! Mirrors T3's `offerablePromptSuggestion`: a suggestion must carry a letter
//! or digit, must not imitate a delegated task or a pull request watch
//! update, and must not repeat the prompt itself or an attachment marker the
//! composer appended.

/// Instruction for a harness that predicts the next prompt by sampling a
/// throwaway turn. Kept verbatim so the sample behaves like T3's.
pub const PROMPT_SUGGESTION_INSTRUCTION: &str = "Predict the human user's next message in their own words, under 20 words. Never mimic automatic notifications. If there's no clear follow-up, reply with nothing. Output only the message. Do not use tools.";

/// The trimmed suggestion, or None when it is not worth offering.
pub fn offerable_prompt_suggestion(suggestion: &str, prompt: &str) -> Option<String> {
    let text = suggestion.trim();
    if !text.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    if text.starts_with("Delegated task") {
        return None;
    }
    if update_on_pull_request(text) {
        return None;
    }
    if repeats_prompt(text, prompt) {
        return None;
    }
    Some(text.to_string())
}

/// A watch update arrives as user input on delegated threads; a prediction
/// must not imitate one.
fn update_on_pull_request(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("update on pull request #") else {
        return false;
    };
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    let after = &rest[digits..];
    after.starts_with(" (") || after.starts_with(',') || after.starts_with(':')
}

/// The model can echo the prompt or an attachment marker from an earlier
/// upload, sometimes behind an `Ultrathink:` prefix.
fn repeats_prompt(text: &str, prompt: &str) -> bool {
    let unprefixed = strip_ultrathink(text);
    if unprefixed.starts_with(crate::attachments::MARKER_PREFIX)
        || unprefixed.starts_with(crate::attachments::FILE_MARKER_PREFIX)
    {
        return true;
    }
    let prompt = prompt.trim();
    !prompt.is_empty() && prompt.eq_ignore_ascii_case(unprefixed.trim())
}

fn strip_ultrathink(text: &str) -> &str {
    let trimmed = text.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ultrathink:") {
        trimmed["ultrathink:".len()..].trim_start()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trimmed_suggestion_is_offered() {
        assert_eq!(
            offerable_prompt_suggestion("  add tests for subtract\n", "add subtract()"),
            Some("add tests for subtract".to_string())
        );
    }

    #[test]
    fn a_suggestion_without_a_letter_or_digit_is_refused() {
        assert_eq!(offerable_prompt_suggestion(" ... ", "do it"), None);
        assert_eq!(offerable_prompt_suggestion(" - ", "do it"), None);
        assert_eq!(offerable_prompt_suggestion("", "do it"), None);
    }

    #[test]
    fn a_delegated_task_or_watch_update_is_refused() {
        assert_eq!(
            offerable_prompt_suggestion("Delegated task: run the tests", "go"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("Update on pull request #12 (checks passed)", "go"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("update on pull request #7, look", "go"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("Update on pull request #9: fixed", "go"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("Update on pull request #9", "go"),
            Some("Update on pull request #9".to_string())
        );
        assert_eq!(
            offerable_prompt_suggestion("Update on pull request #9(later)", "go"),
            Some("Update on pull request #9(later)".to_string())
        );
        assert_eq!(
            offerable_prompt_suggestion("Update on pull request without a number", "go"),
            Some("Update on pull request without a number".to_string())
        );
        assert_eq!(
            offerable_prompt_suggestion("update on pull request #abc", "go"),
            Some("update on pull request #abc".to_string())
        );
    }

    #[test]
    fn a_repeat_of_the_prompt_is_refused() {
        assert_eq!(
            offerable_prompt_suggestion("Fix the build", "fix the build"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("Ultrathink: Fix the build", "fix the build"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("Fix the build now", "fix the build"),
            Some("Fix the build now".to_string())
        );
    }

    #[test]
    fn the_sample_instruction_matches_t3() {
        assert_eq!(
            PROMPT_SUGGESTION_INSTRUCTION,
            "Predict the human user's next message in their own words, under 20 words. Never mimic automatic notifications. If there's no clear follow-up, reply with nothing. Output only the message. Do not use tools."
        );
    }

    #[test]
    fn an_attachment_marker_is_refused() {
        assert_eq!(
            offerable_prompt_suggestion("[image: /tmp/a.png]", "see this"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("[file: /tmp/a.pdf]", "see this"),
            None
        );
        assert_eq!(
            offerable_prompt_suggestion("Ultrathink: [image: /tmp/a.png]", "see this"),
            None
        );
    }
}
