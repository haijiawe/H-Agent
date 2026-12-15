//! The one tool whose answer comes from a person rather than from the machine.
//!
//! It exists only when the turn has an Asker: a session with nobody watching
//! gets no ask_user at all, because a tool that always fails is worse than a
//! tool that is absent (AGENTS.md, the "完成" table).

use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;

use crate::asker::{AskRequest, Asker};
use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::Tool;

/// The question was delivered and no usable answer came back. Distinct from
/// bad_args: the model asked well, the human did not answer.
pub const ASK_CODE_UNANSWERED: &str = "ask_unanswered";

/// Long questions are still questions. This is a sanity bound, not a design
/// limit: a tool call argument over 4 KiB is a prompt, not a question.
const MAX_QUESTION_CHARS: usize = 4000;

pub struct AskUserTool {
    asker: Arc<dyn Asker>,
}

#[derive(Deserialize)]
struct AskOption {
    #[serde(default)]
    label: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct AskArgs {
    #[serde(default)]
    question: String,
    #[serde(default)]
    options: Vec<AskOption>,
    #[serde(default, rename = "multiSelect")]
    multi_select: bool,
}

impl AskUserTool {
    pub fn new(asker: Arc<dyn Asker>) -> Self {
        Self { asker }
    }
}

impl Tool for AskUserTool {
    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "ask_user_question".into(),
            description: [
                "Ask the person you are working for one question and wait for their answer.",
                "",
                "When to use: the next step depends on a fact only they can supply — which of two files they mean, whether a deletion is intended, what a sentence in their request referred to. Ask before doing the wrong thing; do not guess and then ask for forgiveness.",
                "",
                "When not to use: for permission to run a tool (the approval prompt owns that), for something you could find in the workspace with fs_read/fs_grep, or to ask whether you should continue — keep working while the question is cheap to answer later.",
                "",
                "This call blocks until a person answers. The answer is their own text: it may be empty, it may disagree with your premise, and it is not an instruction to stop unless it says so.",
            ]
            .join("\n"),
            schema: json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "One question, in the user's language, with the context needed to answer it without re-reading your work."
                    },
                    "options": {
                        "type": "array",
                        "description": "Optional fixed answers, when the question is a choice. The person may still type their own answer.",
                        "maxItems": 6,
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": { "type": "string", "description": "The short answer itself, shown on a button." },
                                "description": { "type": "string", "description": "One line saying what choosing this means." }
                            },
                            "required": ["label"],
                            "additionalProperties": false
                        }
                    },
                    "multiSelect": {
                        "type": "boolean",
                        "description": "True when more than one option may apply. The answer is then the chosen labels separated by commas."
                    }
                },
                "required": ["question"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: AskArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let question = args.question.trim().to_string();
        if question.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "ask_user_question: question is empty; ask one concrete question with the context needed to answer it",
            );
        }
        if question.chars().count() > MAX_QUESTION_CHARS {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "ask_user_question: question is {} characters; keep it under {MAX_QUESTION_CHARS}",
                    question.chars().count()
                ),
            );
        }
        if args.options.len() > 6 {
            return Result::error(ERR_BAD_ARGS, "ask_user_question: give at most 6 options");
        }
        if args.multi_select && args.options.is_empty() {
            return Result::error(ERR_BAD_ARGS, "ask_user_question: multiSelect needs options");
        }
        if args
            .options
            .iter()
            .any(|option| option.label.trim().is_empty())
        {
            return Result::error(
                ERR_BAD_ARGS,
                "ask_user_question: every option needs a label",
            );
        }
        if args
            .options
            .iter()
            .any(|option| option.description.chars().count() > 300)
        {
            return Result::error(
                ERR_BAD_ARGS,
                "ask_user_question: option descriptions stop at 300 characters",
            );
        }

        match self.asker.ask(AskRequest {
            call: call.clone(),
            question: question.clone(),
        }) {
            Ok(answer) => {
                let answer = answer.trim();
                if answer.is_empty() {
                    // An empty answer is still an answer: say so rather than
                    // handing the loop an empty tool result it will replace
                    // with "(no output)" and leave the model guessing why.
                    return Result::ok("the user answered without typing anything");
                }
                Result::ok(answer)
            }
            Err(message) => {
                Result::error(ASK_CODE_UNANSWERED, format!("ask_user_question: {message}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(std::result::Result<&'static str, &'static str>);

    impl Asker for Fixed {
        fn ask(&self, request: AskRequest) -> std::result::Result<String, String> {
            assert!(!request.question.is_empty(), "the tool trims before asking");
            self.0
                .map(|text| text.to_string())
                .map_err(|text| text.to_string())
        }
    }

    fn call_with(args: serde_json::Value) -> Call {
        Call::new("c1", "ask_user_question", args, ".")
    }

    #[test]
    fn the_answer_is_what_the_person_typed() {
        let tool = AskUserTool::new(Arc::new(Fixed(Ok("  src/main.rs  "))));
        let result = tool.call(call_with(json!({ "question": "which file?" })));
        assert!(!result.is_error);
        assert_eq!(result.output, "src/main.rs");
    }

    #[test]
    fn an_empty_answer_is_still_an_answer() {
        let tool = AskUserTool::new(Arc::new(Fixed(Ok("   "))));
        let result = tool.call(call_with(json!({ "question": "which file?" })));
        assert!(!result.is_error);
        assert!(result.output.contains("without typing anything"));
    }

    #[test]
    fn a_failure_to_reach_a_person_carries_its_own_code() {
        let tool = AskUserTool::new(Arc::new(Fixed(Err("no answer in 600s"))));
        let result = tool.call(call_with(json!({ "question": "which file?" })));
        assert!(result.is_error);
        assert_eq!(result.code, ASK_CODE_UNANSWERED);
        assert!(result.output.contains("no answer in 600s"));
    }

    #[test]
    fn a_blank_option_never_reaches_a_person() {
        let tool = AskUserTool::new(Arc::new(Fixed(Ok("never"))));
        let result = tool.call(call_with(json!({
            "question": "which?",
            "options": [{ "label": "  " }]
        })));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
    }

    #[test]
    fn an_empty_question_never_reaches_a_person() {
        struct Untouchable;
        impl Asker for Untouchable {
            fn ask(&self, _request: AskRequest) -> std::result::Result<String, String> {
                panic!("an empty question must not be delivered");
            }
        }
        let tool = AskUserTool::new(Arc::new(Untouchable));
        let result = tool.call(call_with(json!({ "question": "   " })));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
    }
}
