//! The frozen tool boundary, ported from `forge-go/internal/tool/contract.go`.
//!
//! A `Call` carries model-supplied JSON and an explicit workspace. A `Result`
//! is data for the loop to record; a failing tool is not a failed Rust call.

use std::fmt;
use std::time::{Duration, Instant};

use agent_evolution_llm::{ContentPart, ToolCall, ToolSpec};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Tool-result metadata. Kept as JSON so the event payload needs no conversion.
pub type Meta = Map<String, Value>;

pub const ERR_BAD_ARGS: &str = "bad_args";
pub const CODE_CANCELLED: &str = "cancelled";
pub const CODE_TIMEOUT: &str = "timeout";
pub const CODE_OUTSIDE_WORKSPACE: &str = "outside_workspace";
pub const CODE_NOT_FOUND: &str = "not_found";
pub const CODE_DENIED: &str = "denied";
pub const CODE_IO_ERROR: &str = "io_error";

/// One tool invocation. Workspace is supplied by the caller, never from CWD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    #[serde(rename = "callId")]
    pub id: String,
    #[serde(rename = "tool")]
    pub name: String,
    #[serde(default = "empty_object")]
    pub args: Value,
    #[serde(default)]
    pub workspace: String,
    /// Set only by the executor after the operator approved an explicit
    /// `escalate:true` request. A model cannot set it: arguments are decoded
    /// separately, and this field is never serialized.
    #[serde(skip)]
    pub approved_escalation: bool,
    /// When this invocation must be finished by, if the tool declared a budget.
    ///
    /// Set by the executor from [`Tool::timeout`] and never serialized: it is a
    /// scheduling fact about this run, not part of the request the model made, so
    /// it must not become part of the call that gets recorded or replayed.
    #[serde(skip)]
    pub deadline: Option<Instant>,
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

impl Call {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        args: Value,
        workspace: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            args,
            workspace: workspace.into(),
            approved_escalation: false,
            deadline: None,
        }
    }

    /// Whether the model explicitly asked to run this call outside the sandbox.
    ///
    /// This is an argument, not a grant: policy must turn it into an approval,
    /// and only the executor may set [`Self::approved_escalation`] after the
    /// operator says yes.
    pub fn requests_escalation(&self) -> bool {
        self.args
            .get("escalate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Absolute roots the model asked to add for this one shell call. This is a
    /// request, not a grant: the executor must approve it, and the shell tool
    /// turns it into a per-call sandbox policy only after that proof.
    pub fn requested_extra_write(&self) -> Vec<String> {
        self.args
            .get("extraWrite")
            .and_then(Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|path| !path.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Either form of boundary relief: leave the sandbox entirely, or widen it
    /// with approved roots for this call. Both need one operator decision.
    pub fn requests_sandbox_relief(&self) -> bool {
        self.requests_escalation() || !self.requested_extra_write().is_empty()
    }

    /// Adapt a frozen provider `ToolCall` without changing its shape.
    pub fn from_tool_call(call: &ToolCall, workspace: impl Into<String>) -> Self {
        Self {
            id: call.id.clone(),
            name: call.name.clone(),
            args: call.args.clone(),
            workspace: workspace.into(),
            approved_escalation: false,
            deadline: None,
        }
    }

    /// Give this call a budget starting now.
    pub fn with_budget(mut self, budget: Duration) -> Self {
        self.deadline = Some(Instant::now() + budget);
        self
    }

    /// How much of the budget is left, or `None` when the tool declared none.
    ///
    /// `Some(ZERO)` means the budget is spent. Tools that can stop early should
    /// ask this between units of work, not mid-write: half a write is worse than
    /// a late one.
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }
}

/// The result of a tool call. `code` distinguishes expected failures from
/// ordinary text output; `is_error` is the coarse signal for the model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Result {
    pub output: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, rename = "isError")]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(default, skip_serializing_if = "Meta::is_empty")]
    pub meta: Meta,
    /// Non-text parts this tool produced (currently images).
    ///
    /// A tool result is a text message on every chat-completions wire, so bytes
    /// cannot ride here — the loop turns them into a follow-up user message.
    /// Skipped by serde because a result is what gets written to the log, and the
    /// log records metadata, never bodies (`docs/contracts/events-v1.md` §4.0.1).
    #[serde(skip)]
    pub parts: Vec<ContentPart>,
}

impl Result {
    /// A successful textual result.
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ..Self::default()
        }
    }

    /// A failure with a stable machine-readable code.
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            output: message.into(),
            is_error: true,
            code: code.into(),
            meta: Map::new(),
            truncated: false,
            parts: Vec::new(),
        }
    }

    /// Attach non-text parts to this result.
    ///
    /// The loop, not this crate, decides what to do with them: a tool result is
    /// a text message on the wire, so bytes that must reach the model travel as
    /// a follow-up user message carrying exactly these parts.
    pub fn with_parts(mut self, parts: Vec<ContentPart>) -> Self {
        self.parts = parts;
        self
    }

    pub fn has_parts(&self) -> bool {
        !self.parts.is_empty()
    }

    pub fn with_meta(mut self, key: impl Into<String>, value: Value) -> Self {
        self.meta.insert(key.into(), value);
        self
    }

    pub fn is_ok(&self) -> bool {
        !self.is_error && self.code.is_empty()
    }
}

impl Result {
    /// Fold an already-run `verify` result into the edit that triggered it.
    ///
    /// The post-edit check is configured in one place (`verify.after_edit`) and
    /// applied by three runners — the wiring's, a subagent's, the team worker's.
    /// This method is that shared application, so the three cannot disagree
    /// about what "ran" means: a `verify` that found no environment manifest
    /// answers `present: false` and is recorded as *not run*, never pasted as if
    /// it had passed. The edit itself stays successful when the check fails; the
    /// model needs both facts, not a rewritten history.
    pub fn with_auto_verify(mut self, verify: Result) -> Result {
        if verify.meta.get("present").and_then(Value::as_bool) == Some(false) {
            self.meta.insert(
                "autoVerify".into(),
                Value::Object(
                    [
                        ("ran".to_owned(), Value::Bool(false)),
                        (
                            "reason".to_owned(),
                            Value::String("no environment manifest".to_owned()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            );
            return self;
        }
        if !verify.output.trim().is_empty() {
            self.output.push_str("\n\n[auto verify]\n");
            self.output.push_str(&verify.output);
            if !self.output.ends_with('\n') {
                self.output.push('\n');
            }
        }
        self.truncated |= verify.truncated;
        let mut auto = Meta::new();
        auto.insert("ran".into(), Value::Bool(true));
        auto.insert("isError".into(), Value::Bool(verify.is_error));
        auto.insert("code".into(), Value::String(verify.code));
        self.meta.insert("autoVerify".into(), Value::Object(auto));
        self
    }
}

/// Whether a successful call of this tool is an edit, which is what triggers
/// `verify.after_edit`.
///
/// The list lives here because three runners need it and a predicate copied
/// three times is a predicate that drifts: add a fourth edit tool and only two
/// of the three verify it.
pub fn is_edit_tool(name: &str) -> bool {
    matches!(name, "fs_write" | "fs_edit" | "fs_apply_patch")
}

impl fmt::Display for Result {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.output)
    }
}

/// Decode a call's JSON arguments. Null and a missing object both mean `{}`.
pub fn decode_args<T: DeserializeOwned>(call: &Call) -> std::result::Result<T, Result> {
    let value = if call.args.is_null() {
        json!({})
    } else {
        call.args.clone()
    };
    serde_json::from_value(value).map_err(|err| {
        Result::error(
            ERR_BAD_ARGS,
            format!("{}: invalid arguments: {}", call.name, err),
        )
    })
}

/// The minimal surface every builtin implements.
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn call(&self, call: Call) -> Result;

    /// Whether two calls of this tool may run at the same time.
    ///
    /// Only a tool whose whole effect is to observe something may answer
    /// `true`: read a file, list a glob, search, fetch a URL. Anything that
    /// writes, spawns a process, or asks a human stays `false`, because the
    /// agent loop uses `false` as a barrier and a wrong `true` here is a
    /// data race between two side effects that the log can never explain.
    fn parallel_safe(&self) -> bool {
        false
    }

    /// Whether this tool's output can carry an instruction from outside the
    /// harness: a command's text, a file's bytes, a page, another model's
    /// answer.
    ///
    /// The executor stamps the answer onto the result, so the trust boundary is
    /// decided by the tool next to the code that reads, instead of by a name
    /// list in the loop that has to be kept in step with it. `false` is the
    /// default because a tool that only writes, counts or asks a human carries
    /// nothing an outsider chose — and labelling it would spend the model's
    /// attention on text that is already ours.
    fn untrusted(&self) -> bool {
        false
    }

    /// How long one call of this tool may take, or `None` for "no budget".
    ///
    /// The executor turns this into a deadline on the call; the tool decides
    /// whether to look at it. `None` is the honest default: a budget a tool will
    /// not check is a promise to the operator that nothing keeps, and cutting a
    /// write off half way is worse than letting it finish. Only a tool that can
    /// stop between units of work — between files, between lines, between
    /// requests — should answer `Some`.
    fn timeout(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_null_args_as_empty_object() {
        #[derive(Deserialize)]
        struct Empty {}
        let call = Call::new("c1", "tool", Value::Null, ".");
        let decoded: std::result::Result<Empty, Result> = decode_args(&call);
        assert!(decoded.is_ok());
    }
}
