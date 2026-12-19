//! Authenticated operator routes for the desktop `computer` tool policy and
//! activity stream. The policy file format lives in the tool crate so both
//! sides read/write the exact same schema.

use std::path::Path;

use h_agent_tool::builtin::computer_policy::{
    clear_activity, load_policy, read_activity, save_policy, ComputerPolicy,
};
use serde_json::json;

use super::store;
use super::Response;

pub fn report(data_dir: &Path) -> serde_json::Value {
    let policy = load_policy(data_dir);
    let activity = read_activity(data_dir, 100);
    json!({
        "policy": policy,
        "activity": activity,
        "mode": policy.mode,
    })
}

pub fn handle_save_policy(data_dir: &Path, body: &[u8]) -> Response {
    let value = match store::parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let policy: ComputerPolicy = match serde_json::from_value(value) {
        Ok(policy) => policy,
        Err(err) => {
            return Response::error(
                422,
                "unprocessable",
                format!("invalid computer policy: {err}"),
            )
        }
    };
    match save_policy(data_dir, policy) {
        Ok(saved) => Response::json(200, &json!({ "policy": saved })),
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn handle_clear_activity(data_dir: &Path) -> Response {
    match clear_activity(data_dir) {
        Ok(()) => Response::json(200, &json!({ "cleared": true })),
        Err(message) => Response::error(500, "internal_error", message),
    }
}
