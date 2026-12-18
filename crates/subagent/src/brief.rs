//! The handoff sheet (交接单) a parent attaches when it delegates.
//!
//! The delegation tool has always taken a single `prompt` string, which forces
//! the parent to either repeat everything it already did inside one blob of
//! prose or leave it out and let the child rediscover it by reading the same
//! files again. A brief is the same handoff in a fixed shape: the goal, what
//! the parent already knows and did, where to start reading, the constraints,
//! the dead ends not to repeat, and what "done" looks like.
//!
//! It is not stored separately and there is no second channel: [`render`]
//! appends it to the child's first user message under the prompt, so the child
//! reads it exactly like any other instruction and the transcript shows both
//! halves together. The receipt ([`crate::receipt`]) is the way back up.
//!
//! [`render`]: Brief::render

use serde::Deserialize;
use serde_json::{json, Value};

/// Version of the brief shape. Bump when a field is renamed or its meaning
/// changes; the schema is advertised to the model, not written to any log.
pub const BRIEF_VERSION: u32 = 1;

/// The JSON schema advertised as the `brief` argument of the `subagent` tool.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "description": "Optional handoff sheet (交接单) attached under `prompt`: what you already did and found, so the child does not re-read or re-try it. Keep it short and factual.",
        "properties": {
            "goal": {
                "type": "string",
                "description": "One sentence: the outcome this child is responsible for."
            },
            "context": {
                "type": "string",
                "description": "What you already did or found that the child can take as given and need not redo (facts, decisions, conclusions)."
            },
            "files": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Files or directories to look at first (paths relative to the workspace)."
            },
            "constraints": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Rules the child must respect (scope limits, compatibility, style, what not to touch)."
            },
            "avoid": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Approaches already tried that failed or were rejected, so the child does not repeat them."
            },
            "done": {
                "type": "string",
                "description": "What a complete answer looks like: the evidence or change expected back."
            }
        },
        "additionalProperties": false
    })
}

/// A structured handoff. Every field is optional, but a brief that sets none of
/// them is treated as absent (the prompt is sent unchanged).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Brief {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub avoid: Vec<String>,
    #[serde(default)]
    pub done: String,
}

fn cleaned(items: &[String]) -> Vec<&str> {
    items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .collect()
}

impl Brief {
    /// Parse the `brief` argument. Unknown fields are refused, like every other
    /// delegation argument: a misspelt key must not silently drop a handoff.
    pub fn parse(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|error| format!("invalid brief: {error}"))
    }

    /// True when nothing was filled in.
    pub fn is_empty(&self) -> bool {
        self.goal.trim().is_empty()
            && self.context.trim().is_empty()
            && cleaned(&self.files).is_empty()
            && cleaned(&self.constraints).is_empty()
            && cleaned(&self.avoid).is_empty()
            && self.done.trim().is_empty()
    }

    /// Render the child's first user message: the task prompt, then the brief
    /// under a divider. An empty brief leaves the prompt untouched.
    pub fn render(&self, prompt: &str) -> String {
        if self.is_empty() {
            return prompt.to_string();
        }
        let mut out = String::new();
        out.push_str(prompt.trim_end());
        out.push_str("\n\n---\n\n");
        out.push_str("**交接单（父代理附上）**：以下是背景与约束，本轮任务以上文为准。\n");
        if !self.goal.trim().is_empty() {
            out.push_str(&format!("\n**目标**：{}\n", self.goal.trim()));
        }
        if !self.context.trim().is_empty() {
            out.push_str("\n**父代理已知**（已经做过或查到，可直接采信，不必重做）：\n\n");
            out.push_str(self.context.trim());
            out.push('\n');
        }
        let files = cleaned(&self.files);
        if !files.is_empty() {
            out.push_str("\n**先看**：\n");
            for file in files {
                out.push_str(&format!("- `{file}`\n"));
            }
        }
        let constraints = cleaned(&self.constraints);
        if !constraints.is_empty() {
            out.push_str("\n**约束**：\n");
            for item in constraints {
                out.push_str(&format!("- {item}\n"));
            }
        }
        let avoid = cleaned(&self.avoid);
        if !avoid.is_empty() {
            out.push_str("\n**别重复**（试过且走不通）：\n");
            for item in avoid {
                out.push_str(&format!("- {item}\n"));
            }
        }
        if !self.done.trim().is_empty() {
            out.push_str(&format!("\n**完成标准**：{}\n", self.done.trim()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_advertises_the_versioned_fields() {
        let schema = schema();
        for field in ["goal", "context", "files", "constraints", "avoid", "done"] {
            assert!(schema["properties"].get(field).is_some(), "{field} missing");
        }
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(BRIEF_VERSION, 1);
    }

    #[test]
    fn an_empty_brief_leaves_the_prompt_untouched() {
        let brief = Brief::parse(&json!({})).unwrap();
        assert!(brief.is_empty());
        assert_eq!(brief.render("查看目录"), "查看目录");
        let blank =
            Brief::parse(&json!({"goal": "  ", "files": ["", " "], "context": "\n"})).unwrap();
        assert!(blank.is_empty());
        assert_eq!(blank.render("查看目录"), "查看目录");
    }

    #[test]
    fn a_filled_brief_is_rendered_under_the_prompt() {
        let brief = Brief::parse(&json!({
            "goal": "确认工作区顶层有哪些目录",
            "context": "我已经看过 Cargo.toml，没有额外的 workspace 成员。",
            "files": ["Cargo.toml", "crates/"],
            "constraints": ["只读，不要改任何文件"],
            "avoid": ["别再跑 cargo build"],
            "done": "给出顶层目录清单和依据文件"
        }))
        .unwrap();
        let text = brief.render("列出 demo-workspace 的顶层目录。");
        assert!(
            text.starts_with("列出 demo-workspace 的顶层目录。"),
            "{text}"
        );
        assert!(text.contains("**交接单（父代理附上）**"), "{text}");
        assert!(
            text.contains("**目标**：确认工作区顶层有哪些目录"),
            "{text}"
        );
        assert!(
            text.contains("Cargo.toml，没有额外的 workspace 成员"),
            "{text}"
        );
        assert!(text.contains("- `crates/`"), "{text}");
        assert!(text.contains("- 只读，不要改任何文件"), "{text}");
        assert!(
            text.contains("**别重复**（试过且走不通）：\n- 别再跑 cargo build"),
            "{text}"
        );
        assert!(
            text.contains("**完成标准**：给出顶层目录清单和依据文件"),
            "{text}"
        );
    }

    #[test]
    fn empty_sections_are_omitted() {
        let brief = Brief::parse(&json!({"goal": "只要目标"})).unwrap();
        let text = brief.render("任务");
        assert!(text.contains("**目标**：只要目标"), "{text}");
        for heading in [
            "**父代理已知**",
            "**先看**",
            "**约束**",
            "**别重复**",
            "**完成标准**",
        ] {
            assert!(
                !text.contains(heading),
                "{heading} should be omitted: {text}"
            );
        }
    }

    #[test]
    fn unknown_fields_are_refused() {
        let error = Brief::parse(&json!({"goal": "x", "goals": ["y"]})).unwrap_err();
        assert!(error.contains("goals"), "{error}");
    }
}
