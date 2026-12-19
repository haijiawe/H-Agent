//! The one tool whose answer comes from a person rather than from the machine.
//!
//! It exists only when the turn has an Asker: a session with nobody watching
//! gets no ask_user at all, because a tool that always fails is worse than a
//! tool that is absent (AGENTS.md, the "完成" table).

use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;

use crate::asker::{AskOutcome, AskRequest, Asker};
use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::Tool;

/// The question was delivered and no usable answer came back. Distinct from
/// bad_args: the model asked well, the human did not answer.
pub const ASK_CODE_UNANSWERED: &str = "ask_unanswered";

/// Long questions are still questions. This is a sanity bound, not a design
/// limit: a tool call argument over 4 KiB is a prompt, not a question.
const MAX_QUESTION_CHARS: usize = 4000;

/// The longest a single question may wait before being left pending.
const MAX_WAIT_MS: u64 = 600_000;

/// Told to the model when a timed question is still pending. It says what is
/// true: the question stays in the session, and the answer will arrive later
/// as a user message, so the model can keep working on what does not depend on it.
const PENDING_TEXT: &str = "the question is still pending in the session; the user has not answered within the wait. Continue with work that does not depend on this answer. If the user answers later, their answer arrives as a new user message.";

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
    /// Zero (the default) blocks until answered. A positive value waits that
    /// many milliseconds, then leaves the question pending in the session.
    #[serde(default, rename = "waitMs")]
    wait_ms: u64,
}

impl AskUserTool {
    pub fn new(asker: Arc<dyn Asker>) -> Self {
        Self { asker }
    }
}

impl Tool for AskUserTool {
    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "ask_user_question".into(),
            description: [
                "Ask the person you work for one question and wait for their answer.",
                "",
                "Use when the next step depends on a fact only they can supply (which file, whether to delete, what a phrase meant); ask instead of guessing.",
                "",
                "Don't use for tool permission, facts you can read in the workspace, or whether to continue.",
                "",
                "Blocks until answered by default. With waitMs (e.g. 30000), waits up to that long, then returns pending; the question stays answerable and a later answer arrives as a user message. The answer is their text: it may be empty or disagree with your premise.",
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
                    },
                    "waitMs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 600000,
                        "description": "Optional non-blocking wait in milliseconds; 0 blocks until answered. On timeout returns pending and a later answer arrives as a user message."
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

        if args.wait_ms > MAX_WAIT_MS {
            return Result::error(
                ERR_BAD_ARGS,
                format!("ask_user_question: waitMs stops at {MAX_WAIT_MS}"),
            );
        }
        let request = AskRequest {
            call: call.clone(),
            question: question.clone(),
        };
        if args.wait_ms > 0 {
            return match self.asker.ask_timed(request, args.wait_ms) {
                Ok(AskOutcome::Answered(answer)) => answered(&answer),
                Ok(AskOutcome::Pending) => Result::ok(PENDING_TEXT),
                Err(message) => {
                    Result::error(ASK_CODE_UNANSWERED, format!("ask_user_question: {message}"))
                }
            };
        }
        match self.asker.ask(request) {
            Ok(answer) => answered(&answer),
            Err(message) => {
                Result::error(ASK_CODE_UNANSWERED, format!("ask_user_question: {message}"))
            }
        }
    }
}

fn answered(answer: &str) -> Result {
    let answer = answer.trim();
    if answer.is_empty() {
        // An empty answer is still an answer: say so rather than handing the
        // loop an empty tool result it will replace with "(no output)" and
        // leave the model guessing why.
        return Result::ok("the user answered without typing anything");
    }
    Result::ok(answer)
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

    struct Timed(std::result::Result<AskOutcome, &'static str>);

    impl Asker for Timed {
        fn ask(&self, _request: AskRequest) -> std::result::Result<String, String> {
            panic!("waitMs must use ask_timed, not the blocking ask");
        }

        fn ask_timed(
            &self,
            _request: AskRequest,
            wait_ms: u64,
        ) -> std::result::Result<AskOutcome, String> {
            assert_eq!(wait_ms, 25);
            self.0.clone().map_err(|text| text.to_string())
        }
    }

    #[test]
    fn wait_ms_pending_is_a_normal_tool_result_not_an_error() {
        let tool = AskUserTool::new(Arc::new(Timed(Ok(AskOutcome::Pending))));
        let result = tool.call(call_with(json!({
            "question": "deploy now?",
            "waitMs": 25
        })));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, PENDING_TEXT);
    }

    #[test]
    fn wait_ms_answered_and_failed_outcomes_use_the_normal_paths() {
        let answered = AskUserTool::new(Arc::new(Timed(Ok(AskOutcome::Answered("yes".into())))));
        let result = answered.call(call_with(json!({
            "question": "deploy now?",
            "waitMs": 25
        })));
        assert!(!result.is_error);
        assert_eq!(result.output, "yes");

        let failed = AskUserTool::new(Arc::new(Timed(Err("nobody is watching"))));
        let result = failed.call(call_with(json!({
            "question": "deploy now?",
            "waitMs": 25
        })));
        assert!(result.is_error);
        assert_eq!(result.code, ASK_CODE_UNANSWERED);
        assert!(result.output.contains("nobody is watching"));
    }

    #[test]
    fn wait_ms_over_the_ceiling_is_rejected_before_asking() {
        let tool = AskUserTool::new(Arc::new(Timed(Ok(AskOutcome::Pending))));
        let result = tool.call(call_with(json!({
            "question": "deploy now?",
            "waitMs": MAX_WAIT_MS + 1
        })));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
    }

    #[test]
    fn a_plain_asker_ignores_wait_ms_through_the_default_timed_fallback() {
        let tool = AskUserTool::new(Arc::new(Fixed(Ok("fallback"))));
        let result = tool.call(call_with(json!({
            "question": "deploy now?",
            "waitMs": 1000
        })));
        assert!(!result.is_error);
        assert_eq!(result.output, "fallback");
    }
}
