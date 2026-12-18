//! `session_send_message`: let one ordinary web session hand a message to
//! another ordinary web session on the same server.
//!
//! The tool is built per session so it knows its own id; the delivery rules
//! live in `h_agent_server::Server::send_message_between` (busy target →
//! durable next-step steer, idle target → new turn, self/archived/ended/
//! subagent-owned targets refused). Subagent children have their own control
//! tools and are deliberately not reachable through this one.

use std::sync::Arc;

use h_agent_llm::ToolSpec;
use h_agent_server::Server;
use h_agent_tool::contract::{decode_args, Call, Result as ToolResult};
use h_agent_tool::Tool;
use serde::Deserialize;
use serde_json::json;

pub const NAME: &str = "session_send_message";

pub struct SessionMessageTool {
    server: Arc<Server>,
    from_session: String,
}

impl SessionMessageTool {
    pub fn new(server: Arc<Server>, from_session: impl Into<String>) -> Self {
        Self {
            server,
            from_session: from_session.into(),
        }
    }
}

#[derive(Deserialize)]
struct Args {
    session_id: String,
    message: String,
}

impl Tool for SessionMessageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME.into(),
            description: "Send a message to another ordinary conversation on this server by its session id. If the target is currently working, the message is queued as a steering note for its next step; if it is idle, it starts a new turn there. Use this when the user asks you to notify, hand work to, or coordinate with another conversation. It cannot target the current session, archived or ended sessions, or subagent sessions (use the subagent tools for those). Returns JSON with message_id, session_id, seq and delivery (\"steer\" or \"turn\").\n\nExample: {\"session_id\":\"s_abc123\",\"message\":\"the build is fixed, rerun the tests\"}".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Id of the target ordinary session."},
                    "message": {"type": "string", "description": "Message text to deliver. Must not be empty."}
                },
                "required": ["session_id", "message"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: Args = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        match self
            .server
            .send_message_between(&self.from_session, &args.session_id, &args.message)
        {
            Ok((seq, steered)) => {
                let target = args.session_id.trim();
                let payload = json!({
                    "message_id": format!("{target}:{seq}"),
                    "session_id": target,
                    "seq": seq,
                    "delivery": if steered { "steer" } else { "turn" },
                });
                ToolResult::ok(payload.to_string())
            }
            Err(message) => ToolResult::error("session_send_failed", format!("{NAME}: {message}")),
        }
    }
}
