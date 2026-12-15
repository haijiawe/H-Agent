//! Policy and approval boundaries, ported from `forge-go/internal/tool/approval.go`.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Call;

/// What a policy says about one call. The default is deny: a policy that fails
/// to classify a call must not fall through to permission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    #[default]
    Deny,
    Ask,
    Allow,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Pure, fast classification of a call. No filesystem reads, no side effects.
pub trait Policy: Send + Sync {
    fn decide(&self, call: &Call) -> (Decision, String);

    /// True when this policy describes a boundary that is already unsandboxed.
    /// `escalate:true` then asks for something the mode already gives every
    /// command, so the executor strips it before asking anyone. A hand-written
    /// policy leaves this false: it can gate calls but cannot claim a sandbox.
    fn escalation_is_redundant(&self) -> bool {
        false
    }
}

/// The question presented to a human. The loop records the request; the answer
/// belongs to whoever produced it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub call: Call,
    pub reason: String,
    /// Set by a recorder that wrote an `approval/request` row, so a browser
    /// approver can wait for the decision naming this exact approval rather
    /// than any older decision that happens to reuse the provider's call id.
    #[serde(default)]
    pub approval_id: String,
}

/// The one argument a person needs to see before consenting: the file, the
/// command, or the search root. Falling back to compact JSON keeps an unknown
/// tool honest instead of pretending it has no target. Long values are clipped
/// by characters, so a multi-byte path cannot be cut inside one.
pub fn call_target(call: &Call) -> String {
    let Value::Object(args) = &call.args else {
        return "—".to_string();
    };
    for key in ["path", "file_path", "command", "cmd", "pattern"] {
        if let Some(Value::String(text)) = args.get(key) {
            if !text.trim().is_empty() {
                return clip(text, 160);
            }
        }
        if let Some(Value::Array(items)) = args.get(key) {
            let joined = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.trim().is_empty() {
                return clip(&joined, 160);
            }
        }
    }
    if let Some(Value::Array(items)) = args.get("paths") {
        let joined = items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.trim().is_empty() {
            return clip(&joined, 160);
        }
    }
    serde_json::to_string(args)
        .map(|text| clip(&text, 160))
        .unwrap_or_else(|_| "—".to_string())
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index == max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Asks a human. `None` in the executor means no human is available, so every
/// `Decision::Ask` is refused. Errors are messages, not tool outcomes.
pub trait Approver: Send + Sync {
    fn approve(&self, request: ApprovalRequest) -> std::result::Result<bool, String>;

    /// True when this approver writes its own approval/decision record.
    fn records_own_decision(&self) -> bool {
        false
    }
}

/// Marker for an approver that implements `Approver::records_own_decision`.
pub trait DecisionRecorder: Approver {}

/// Adapt a function into a policy.
pub struct PolicyFunc(fn(&Call) -> (Decision, String));

impl PolicyFunc {
    pub fn new(f: fn(&Call) -> (Decision, String)) -> Self {
        Self(f)
    }
}

impl Policy for PolicyFunc {
    fn decide(&self, call: &Call) -> (Decision, String) {
        (self.0)(call)
    }
}

/// Explicit allow policy for tests and embedders; the CLI never uses it.
#[allow(non_upper_case_globals)]
pub const AllowAll: PolicyFunc = PolicyFunc(|_| (Decision::Allow, "no policy".to_string()));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_decision_is_deny() {
        assert_eq!(Decision::default(), Decision::Deny);
        assert_eq!(Decision::Ask.to_string(), "ask");
    }

    #[test]
    fn allow_all_reports_its_reason() {
        let call = Call::new("c", "shell", serde_json::Value::Null, ".");
        assert_eq!(
            AllowAll.decide(&call),
            (Decision::Allow, "no policy".into())
        );
    }

    #[test]
    fn call_target_names_the_file_before_the_rest_of_the_arguments() {
        let call = Call::new(
            "c",
            "fs_edit",
            serde_json::json!({"path": "src/main.rs", "old": "a", "new": "b"}),
            "/ws",
        );
        assert_eq!(call_target(&call), "src/main.rs");
    }

    #[test]
    fn call_target_clips_a_long_command_at_a_character_boundary() {
        let command = "x".repeat(200);
        let call = Call::new("c", "shell", serde_json::json!({"command": command}), "/ws");
        let target = call_target(&call);
        assert_eq!(
            target.chars().count(),
            161,
            "160 characters plus the ellipsis"
        );
        assert!(target.ends_with('…'));
    }
}
