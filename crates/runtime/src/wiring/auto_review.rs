//! Model-backed automatic tool review.
//!
//! When a session runs in the `auto` approval mode, every individual tool
//! call is first shown to the session's own model. An `allow` verdict sends
//! the call through the normal full-access executor. A `deny` verdict (or a
//! failed review) is escalated to a human approver when one is reachable, so
//! the reviewer is a filter, not the only decision-maker.

use std::sync::Arc;

use h_agent_llm::{Message, Provider, Request};
use h_agent_tool::{ApprovalRequest, Approver, Call, Result as ToolResult, ToolMiddleware};
use serde::Deserialize;

pub const CODE_AUTO_REVIEW_DENIED: &str = "auto_review_denied";
pub const CODE_AUTO_REVIEW_FAILED: &str = "auto_review_failed";

const MAX_REVIEW_ARGS: usize = 12_000;

#[derive(Debug, Deserialize)]
struct Verdict {
    decision: String,
    #[serde(default)]
    reason: String,
}

pub struct AutoReview {
    provider: Arc<dyn Provider>,
    model: String,
    approver: Option<Arc<dyn Approver>>,
    /// Serialize review calls so a parallel `batch` does not fan out uncounted
    /// model requests all at once through the same provider connection.
    lock: std::sync::Mutex<()>,
}

impl AutoReview {
    pub fn new(
        provider: Arc<dyn Provider>,
        model: impl Into<String>,
        approver: Option<Arc<dyn Approver>>,
    ) -> Self {
        Self {
            provider,
            model: model.into(),
            approver,
            lock: std::sync::Mutex::new(()),
        }
    }

    fn review(&self, call: &Call) -> std::result::Result<Verdict, String> {
        let args = serde_json::to_string(&call.args).unwrap_or_else(|_| "<unserializable>".into());
        let args = clip(&args, MAX_REVIEW_ARGS);
        let system = "You are the automatic security reviewer for a coding agent that is about to run with full file and command access. \
Evaluate only the proposed tool call. Allow ordinary coding work: reading and searching files, editing inside the workspace, running tests/builds/git inspection, package installation that the task plausibly needs. \
Deny clearly risky or destructive actions: deleting user data or system directories, destructive git operations such as force-push or hard reset, piping remote content directly into a shell, exfiltrating secrets or credentials, disabling security controls, broad network scanning, or writing outside the workspace without a good reason. \
Reply with strict JSON only, exactly one object: {\"decision\":\"allow\"|\"deny\",\"reason\":\"one short sentence\"}.";
        let user = format!(
            "Workspace: {}\nTool: {}\nArguments:\n{}",
            call.workspace, call.name, args
        );
        let request = Request {
            model: self.model.clone(),
            messages: vec![Message::system(system), Message::user(user)],
            tools: Vec::new(),
            temperature: Some(0.0),
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(256),
            stop: Vec::new(),
        };
        let mut stream = self
            .provider
            .stream(&request)
            .map_err(|error| error.to_string())?;
        let mut text = String::new();
        let mut recv_error = None;
        loop {
            match stream.recv() {
                Ok(Some(delta)) => text.push_str(&delta.text),
                Ok(None) => break,
                Err(error) => {
                    recv_error = Some(error.to_string());
                    break;
                }
            }
        }
        stream.close();
        if let Some(error) = recv_error {
            return Err(error);
        }
        parse_verdict(&text).ok_or_else(|| {
            format!(
                "reviewer returned an unreadable verdict: {}",
                clip(text.trim(), 240)
            )
        })
    }
}

impl ToolMiddleware for AutoReview {
    fn before(&self, call: &Call) -> Option<ToolResult> {
        // Hold the lock for one review so concurrent nested calls see a stable
        // sequence; a poisoned lock still lets the review proceed.
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (allowed, reason, failed) = match self.review(call) {
            Ok(verdict) if verdict.decision.eq_ignore_ascii_case("allow") => {
                (true, verdict.reason, false)
            }
            Ok(verdict) => {
                let reason = if verdict.reason.trim().is_empty() {
                    "the reviewer denied this call".to_string()
                } else {
                    verdict.reason.trim().to_string()
                };
                (false, reason, false)
            }
            Err(error) => (false, format!("automatic review failed: {error}"), true),
        };
        if allowed {
            return None;
        }

        let code = if failed {
            CODE_AUTO_REVIEW_FAILED
        } else {
            CODE_AUTO_REVIEW_DENIED
        };
        let Some(approver) = &self.approver else {
            return Some(ToolResult::error(
                code,
                format!(
                    "automatic review did not allow {} ({}); no human approver is available, so the call was refused",
                    call.name, reason
                ),
            ));
        };
        let request = ApprovalRequest {
            call: call.clone(),
            reason: format!(
                "自动审查未通过 / automatic review did not allow: {reason}. Approve to run this call anyway."
            ),
            approval_id: String::new(),
        };
        match approver.approve(request) {
            Ok(true) => None,
            Ok(false) => Some(ToolResult::error(
                code,
                format!(
                    "automatic review did not allow {} ({}); the operator declined the escalated approval; nothing ran",
                    call.name, reason
                ),
            )),
            Err(error) => Some(ToolResult::error(
                CODE_AUTO_REVIEW_FAILED,
                format!(
                    "automatic review did not allow {} ({}), and asking the operator failed: {error}; nothing ran",
                    call.name, reason
                ),
            )),
        }
    }
}

fn parse_verdict(text: &str) -> Option<Verdict> {
    let trimmed = text.trim();
    let candidate = if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            &trimmed[start..=end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let verdict: Verdict = serde_json::from_str(candidate).ok()?;
    let decision = verdict.decision.trim().to_ascii_lowercase();
    if decision != "allow" && decision != "deny" {
        return None;
    }
    Some(Verdict {
        decision,
        reason: verdict.reason,
    })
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

/// Build the middleware wired into an `auto` session.
pub fn middleware(
    provider: Arc<dyn Provider>,
    model: impl Into<String>,
    approver: Option<Arc<dyn Approver>>,
) -> Arc<dyn ToolMiddleware> {
    Arc::new(AutoReview::new(provider, model, approver))
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::Result as CoreResult;
    use h_agent_llm::{Delta, Stream};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scripted(&'static str);

    struct OneShot(Option<&'static str>);

    impl Stream for OneShot {
        fn recv(&mut self) -> CoreResult<Option<Delta>> {
            Ok(self.0.take().map(|text| Delta {
                text: text.to_string(),
                ..Delta::default()
            }))
        }

        fn close(&mut self) {}
    }

    impl Provider for Scripted {
        fn stream(&self, _request: &Request) -> CoreResult<Box<dyn Stream>> {
            Ok(Box::new(OneShot(Some(self.0))))
        }
    }

    struct CountApprover(Arc<AtomicUsize>, bool);

    impl Approver for CountApprover {
        fn approve(&self, _request: ApprovalRequest) -> std::result::Result<bool, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(self.1)
        }
    }

    fn call() -> Call {
        Call::new(
            "c1",
            "shell",
            json!({"command": "rm -rf /tmp/example"}),
            "/ws",
        )
    }

    #[test]
    fn an_allow_verdict_runs_without_asking_the_human() {
        let asked = Arc::new(AtomicUsize::new(0));
        let middleware = AutoReview::new(
            Arc::new(Scripted(
                "{\"decision\":\"allow\",\"reason\":\"ordinary test\"}",
            )),
            "test-model",
            Some(Arc::new(CountApprover(Arc::clone(&asked), true))),
        );
        assert!(middleware.before(&call()).is_none());
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_deny_verdict_escalates_to_the_human() {
        let asked = Arc::new(AtomicUsize::new(0));
        let middleware = AutoReview::new(
            Arc::new(Scripted(
                "{\"decision\":\"deny\",\"reason\":\"destructive\"}",
            )),
            "test-model",
            Some(Arc::new(CountApprover(Arc::clone(&asked), true))),
        );
        assert!(middleware.before(&call()).is_none(), "human approved");
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        let refused = AutoReview::new(
            Arc::new(Scripted(
                "{\"decision\":\"deny\",\"reason\":\"destructive\"}",
            )),
            "test-model",
            Some(Arc::new(CountApprover(Arc::clone(&asked), false))),
        );
        let result = refused.before(&call()).expect("denied");
        assert!(result.is_error);
        assert_eq!(result.code, CODE_AUTO_REVIEW_DENIED);
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_or_unreadable_review_fails_closed() {
        let middleware = AutoReview::new(
            Arc::new(Scripted("I think it is fine?")),
            "test-model",
            None,
        );
        let result = middleware.before(&call()).expect("failed");
        assert!(result.is_error);
        assert_eq!(result.code, CODE_AUTO_REVIEW_FAILED);
        assert!(result.output.contains("unreadable"));
    }

    #[test]
    fn markdown_fenced_json_is_accepted() {
        let verdict = parse_verdict("```json\n{\"decision\":\"deny\",\"reason\":\"nope\"}\n```")
            .expect("parsed");
        assert_eq!(verdict.decision, "deny");
        assert_eq!(verdict.reason, "nope");
    }
}
