//! JSON schemas shared by the local and remote `fs_*` tools.
//!
//! Both tool sets expose the same five names and argument shapes. Only path
//! wording, the local-only `escalate` approval flag, and the idempotency-key
//! description differ; keeping the schemas here means a new argument is added
//! once instead of twice.

use serde_json::{json, Value};

pub(crate) const ESCALATE_READ: &str = "Set true only when this exact path is outside the workspace and must be read anyway. The operator is asked once; if approved, this one call may read outside. A refusal means nothing is read.";
pub(crate) const ESCALATE_WRITE: &str = "Set true only when this exact path is outside the workspace and must be written anyway. The operator is asked once; if approved, this one call may write outside. A refusal means nothing is written.";
pub(crate) const ESCALATE_EDIT: &str = "Set true only when this exact path is outside the workspace and must be edited anyway. The operator is asked once; if approved, this one call may write outside. A refusal means nothing is changed.";
pub(crate) const ESCALATE_SEARCH: &str = "Set true only when this exact search root is outside the workspace and must be searched anyway. The operator is asked once; if approved, this one call may read outside. A refusal means nothing is read.";

pub(crate) const IDEMPOTENCY_KEY_WRITE_LOCAL: &str = "Stable token for a crash-retried write. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'.";
pub(crate) const IDEMPOTENCY_KEY_WRITE_REMOTE: &str = "Stable token for a crash-retried remote write. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'.";
pub(crate) const IDEMPOTENCY_KEY_EDIT_LOCAL: &str = "Stable token for a crash-retried edit. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'.";
pub(crate) const IDEMPOTENCY_KEY_EDIT_REMOTE: &str = "Stable token for a crash-retried remote edit. Reusing it returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'.";

fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn with_optional(mut properties: Value, key: &str, description: Option<&str>) -> Value {
    if let (Some(description), Some(map)) = (description, properties.as_object_mut()) {
        map.insert(
            key.into(),
            json!({"type": "boolean", "description": description}),
        );
    }
    properties
}

fn with_escalate(properties: Value, description: Option<&str>) -> Value {
    with_optional(properties, "escalate", description)
}

fn with_idempotency_key(mut properties: Value, description: Option<&str>) -> Value {
    if let (Some(description), Some(map)) = (description, properties.as_object_mut()) {
        map.insert(
            "idempotencyKey".into(),
            json!({"type": "string", "description": description}),
        );
    }
    properties
}

/// Schema for `fs_read`; `path_description` names the local or remote root.
pub(crate) fn read(path_description: &str, escalate: Option<&str>) -> Value {
    let properties = json!({
        "path": {"type": "string", "description": path_description},
        "offset": {"type": "integer", "minimum": 1, "description": "First line, 1-based. Default 1."},
        "limit": {"type": "integer", "minimum": 1, "description": "Number of lines. Default: all remaining."},
    });
    object(with_escalate(properties, escalate), &["path"])
}

/// Schema for `fs_write`; `idempotency` is the key description when receipts exist.
pub(crate) fn write(escalate: Option<&str>, idempotency: Option<&str>) -> Value {
    let properties = json!({
        "path": {"type": "string"},
        "content": {"type": "string"},
    });
    let properties = with_idempotency_key(with_escalate(properties, escalate), idempotency);
    object(properties, &["path", "content"])
}

/// Schema for `fs_edit`; `idempotency` is the key description when receipts exist.
pub(crate) fn edit(escalate: Option<&str>, idempotency: Option<&str>) -> Value {
    let properties = json!({
        "path": {"type": "string"},
        "old": {"type": "string"},
        "new": {"type": "string"},
        "replaceAll": {"type": "boolean"},
    });
    let properties = with_idempotency_key(with_escalate(properties, escalate), idempotency);
    object(properties, &["path", "old", "new"])
}

/// Schema for `fs_glob`.
pub(crate) fn glob(escalate: Option<&str>) -> Value {
    let properties = json!({
        "pattern": {"type": "string"},
        "path": {"type": "string"},
    });
    object(with_escalate(properties, escalate), &["pattern"])
}

/// Schema for `fs_grep`.
pub(crate) fn grep(escalate: Option<&str>) -> Value {
    let properties = json!({
        "pattern": {"type": "string"},
        "path": {"type": "string"},
        "include": {"type": "string"},
        "maxResults": {"type": "integer", "minimum": 1},
    });
    object(with_escalate(properties, escalate), &["pattern"])
}
