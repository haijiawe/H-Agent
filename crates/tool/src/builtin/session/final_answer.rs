//! The one tool that ends a turn with a final answer.
//!
//! The loop owns turn termination: a tool result carrying `meta.conclude`
//! stops the remaining calls in the step. This tool supplies the answer in a
//! machine-readable place (`meta.finalAnswer`) so an evaluator never has to
//! guess whether the last assistant message was an answer or a progress note.

use serde::Deserialize;
use serde_json::json;

use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::Tool;

/// A final answer longer than this is almost certainly an explanation, not an
/// answer. Keeping the cap small also keeps the event row bounded.
const MAX_ANSWER_BYTES: usize = 8 * 1024;

pub struct FinalAnswerTool;

#[derive(Deserialize)]
struct FinalAnswerArgs {
    answer: String,
}

impl Tool for FinalAnswerTool {
    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "final_answer".into(),
            description: "Return the final answer and end the turn. Call it exactly once when the task is complete; never for progress, partial results, or a plan. The answer must be the exact value the question asks for: a number, a few words, or a comma-separated list, with no explanation, label, units, markdown, or trailing punctuation. After this call the turn stops, so put everything the answer needs in `answer`.".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "answer":{"type":"string","description":"The exact final answer, and nothing else."}
                },
                "required":["answer"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: FinalAnswerArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let answer = args.answer.trim();
        if answer.is_empty() {
            return Result::error(
                ERR_BAD_ARGS,
                "final_answer: answer must not be empty; put the exact answer in the answer field",
            );
        }
        if answer.len() > MAX_ANSWER_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "final_answer: answer is {} bytes; keep it under {} bytes and put explanations outside the answer",
                    answer.len(),
                    MAX_ANSWER_BYTES
                ),
            );
        }
        Result::ok(answer)
            .with_meta("conclude", json!(true))
            .with_meta("finalAnswer", json!(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(args: serde_json::Value) -> Call {
        Call::new("c1", "final_answer", args, ".")
    }

    #[test]
    fn a_non_empty_answer_concludes_the_turn() {
        let result = FinalAnswerTool.call(call(json!({"answer": "  42  "})));
        assert!(!result.is_error, "{result:?}");
        assert_eq!(result.output, "42");
        assert_eq!(result.meta.get("conclude"), Some(&json!(true)));
        assert_eq!(result.meta.get("finalAnswer"), Some(&json!("42")));
    }

    #[test]
    fn a_blank_answer_is_refused() {
        let result = FinalAnswerTool.call(call(json!({"answer": "   "})));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.output.contains("must not be empty"));
    }

    #[test]
    fn an_explanation_sized_answer_is_refused() {
        let result =
            FinalAnswerTool.call(call(json!({"answer": "x".repeat(MAX_ANSWER_BYTES + 1)})));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(result.output.contains("keep it under"));
    }
}
