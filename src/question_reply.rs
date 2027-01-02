//! The readable form of an answered question card.

use crate::types::{QuestionAnswer, QuestionPrompt};

/// The display form of the answers to one prompt. A secret prompt keeps
/// provider option labels only when every value names one; otherwise it shows
/// `***`.
pub fn answer_display(prompt: Option<&QuestionPrompt>, answers: &[String]) -> String {
    let Some(prompt) = prompt else {
        return answers.join(", ");
    };
    if !prompt.secret {
        return answers
            .iter()
            .map(|answer| prompt.answer_label(answer))
            .collect::<Vec<_>>()
            .join(", ");
    }
    let labels = answers
        .iter()
        .map(|answer| {
            prompt
                .option_for_answer(answer)
                .map(|option| option.label.clone())
        })
        .collect::<Option<Vec<_>>>();
    match labels {
        Some(labels) if !labels.is_empty() => labels.join(", "),
        _ => "***".to_string(),
    }
}

/// The transcript form of an answered card: every prompt's question and its
/// display answer. `/find`, the transcript, and a handoff read this text, so a
/// secret answer stays masked.
pub fn answer_transcript(questions: &[QuestionPrompt], answers: &[QuestionAnswer]) -> String {
    answers
        .iter()
        .map(|answer| {
            let prompt = questions.iter().find(|prompt| prompt.id == answer.id);
            format!(
                "> {}\n\n{}",
                prompt.map(|prompt| prompt.question.as_str()).unwrap_or(""),
                answer_display(prompt, &answer.answers)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::QuestionOption;

    fn prompt(secret: bool) -> QuestionPrompt {
        QuestionPrompt {
            id: "pick".into(),
            header: "Pick".into(),
            question: "Which features?".into(),
            options: vec![
                QuestionOption {
                    id: "option-0".into(),
                    label: "CI".into(),
                    description: String::new(),
                },
                QuestionOption {
                    id: "option-1".into(),
                    label: "Installer".into(),
                    description: String::new(),
                },
            ],
            allow_custom: true,
            multi_select: true,
            max_selections: None,
            secret,
            single_line: false,
        }
    }

    #[test]
    fn transcript_shows_the_question_and_the_chosen_labels() {
        let questions = vec![prompt(false)];
        let answers = vec![QuestionAnswer {
            id: "pick".into(),
            answers: vec!["option-0".into(), "option-1".into()],
        }];
        let text = answer_transcript(&questions, &answers);
        assert!(text.contains("Which features?"), "{text}");
        assert!(text.contains("CI, Installer"), "{text}");
    }

    #[test]
    fn transcript_keeps_a_custom_answer_that_is_not_secret() {
        let questions = vec![prompt(false)];
        let answers = vec![QuestionAnswer {
            id: "pick".into(),
            answers: vec!["only the installer".into()],
        }];
        let text = answer_transcript(&questions, &answers);
        assert!(text.contains("only the installer"), "{text}");
    }

    #[test]
    fn transcript_masks_a_custom_secret_answer() {
        let questions = vec![prompt(true)];
        let answers = vec![QuestionAnswer {
            id: "pick".into(),
            answers: vec!["hunter2".into()],
        }];
        let text = answer_transcript(&questions, &answers);
        assert!(text.contains("Which features?"), "{text}");
        assert!(text.contains("***"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
    }

    #[test]
    fn transcript_keeps_provider_labels_for_a_secret_prompt() {
        let questions = vec![prompt(true)];
        let answers = vec![QuestionAnswer {
            id: "pick".into(),
            answers: vec!["option-0".into()],
        }];
        let text = answer_transcript(&questions, &answers);
        assert!(text.contains("CI"), "{text}");
        assert!(!text.contains("***"), "{text}");
    }
}
