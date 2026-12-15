//! One line of progress for a long task, recorded for the operator.
//!
//! The tool does not write the log: it hands the payload back in `meta.progress`
//! and the loop appends `progress/update` after the tool result. That keeps the
//! one-writer rule intact and makes the row a fact the model cannot fabricate
//! as a message.

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::contract::{decode_args, Call, Result};
use crate::Tool;

/// Bytes kept from `text`. The contract caps the row at 512 bytes; 500 leaves
/// room for the `…` a clipped line ends with.
const MAX_TEXT_BYTES: usize = 500;

const CODE_EMPTY: &str = "progress_empty";
const CODE_PERCENT: &str = "progress_percent";

pub struct ProgressTool;

#[derive(Deserialize)]
struct ProgressArgs {
    text: String,
    #[serde(default)]
    percent: Option<u32>,
}

impl Tool for ProgressTool {
    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "progress".into(),
            description: "Progress for a long task. Call it when a stage ends, not between every tool; it is for the operator, never a model message. `percent` only with a countable end.".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "text":{"type":"string","description":"One line: where the work has got to."},
                    "percent":{"type":"integer","minimum":0,"maximum":100,"description":"0-100; omit if there is no countable end."}
                },
                "required":["text"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ProgressArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let text = args.text.trim();
        if text.is_empty() {
            return Result::error(CODE_EMPTY, "progress: text must not be empty");
        }
        if args.percent.is_some_and(|percent| percent > 100) {
            return Result::error(
                CODE_PERCENT,
                "progress: percent must be between 0 and 100; omit it when there is no countable end",
            );
        }
        let text = if text.len() > MAX_TEXT_BYTES {
            format!(
                "{}…",
                haijiawe_core::truncate_utf8(text, MAX_TEXT_BYTES - 3)
            )
        } else {
            text.to_string()
        };
        let mut row = Map::new();
        row.insert("text".into(), json!(text));
        if let Some(percent) = args.percent {
            row.insert("percent".into(), json!(percent));
        }
        Result::ok("progress recorded").with_meta("progress", Value::Object(row))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(args: Value) -> Call {
        Call::new("c1", "progress", args, ".")
    }

    #[test]
    fn a_valid_update_carries_the_contract_members() {
        let result = ProgressTool.call(call(json!({"text": " running tests ", "percent": 60})));
        assert!(result.is_ok(), "{result:?}");
        let meta = result.meta.get("progress").expect("progress meta");
        assert_eq!(meta.get("text"), Some(&json!("running tests")));
        assert_eq!(meta.get("percent"), Some(&json!(60)));
        assert!(!result.output.is_empty());
    }

    #[test]
    fn blank_text_is_refused() {
        let result = ProgressTool.call(call(json!({"text": "   "})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_EMPTY);
    }

    #[test]
    fn a_percent_past_the_end_is_refused() {
        let result = ProgressTool.call(call(json!({"text": "done", "percent": 101})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_PERCENT);
    }

    #[test]
    fn a_long_line_is_clipped_on_a_rune_boundary() {
        let text = "界".repeat(400);
        let result = ProgressTool.call(call(json!({"text": text})));
        assert!(result.is_ok());
        let meta = result.meta.get("progress").expect("progress meta");
        let kept = meta.get("text").and_then(Value::as_str).expect("text");
        assert!(kept.len() <= 500, "kept {} bytes", kept.len());
        assert!(kept.ends_with('…'));
        assert!(std::str::from_utf8(kept.as_bytes()).is_ok());
    }
}
