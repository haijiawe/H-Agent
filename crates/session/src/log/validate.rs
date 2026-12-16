//! Payload-shape checks at the append boundary.
//!
//! The envelope validator in `core` proves a record has a version, a dense
//! sequence number and a type. It deliberately does not know what a
//! `tool/result` or an `assistant/message` must contain. This module is the
//! session layer's answer: a known event with a malformed payload is refused
//! before it reaches the file, so the next reader never has to choose between
//! refusing the whole log and silently skipping a row the writer believed.
//!
//! The checks are intentionally about shape, not requiredness. Existing logs
//! predate several optional members, and the projection already accepts those
//! rows; requiring a member here would turn a readable old log into an invalid
//! new one. A member that is present must have the right type and, for a closed
//! set, a value the readers know.

use haijiawe_core::{Error, ErrorKind, Event, Result};
use serde_json::Map;

// `stop` is what OpenAI-shaped providers call a natural finish and what older
// rows wrote. The loop maps its own `end_turn` onto that word at the boundary,
// so both spellings are readable and both are accepted here.
const STOP_REASONS: &[&str] = &[
    "end_turn",
    "tool_use",
    "cancelled",
    "max_tokens",
    "error",
    "stop",
];
const STEP_REASONS: &[&str] = &[
    "end_turn",
    "tool_use",
    "cancelled",
    "max_tokens",
    "error",
    "interrupted",
];
// `complete` is the spelling older logs and the Go oracle wrote; the v1
// contract says `completed`, and both are readable by the projection. A writer
// that emits one of them is not malformed, so the shape check accepts both.
const TURN_REASONS: &[&str] = &[
    "completed",
    "complete",
    "cancelled",
    "blocked",
    "error",
    "interrupted",
];

/// Refuse a known event whose payload cannot be projected.
pub fn event(event: &Event) -> Result<()> {
    let Some(payload) = event.payload.as_ref() else {
        return Ok(());
    };
    if payload.is_null() {
        return Ok(());
    }
    let object = payload
        .as_object()
        .ok_or_else(|| invalid(&event.typ, "payload must be a JSON object".to_string()))?;
    match event.typ.as_str() {
        "user/message" => {
            // An older or attachment-only row may carry no text. The projection
            // reads it as empty, so absence is not a shape error; a present
            // member still has to be a string.
            optional_string(object, &["text", "content"], &event.typ)?;
        }
        "assistant/message" => {
            optional_string(object, &["text", "content"], &event.typ)?;
            optional_stop_reason(object, &event.typ)?;
            optional_bool(object, &["partial"], &event.typ)?;
            optional_object(object, &["usage"], &event.typ)?;
        }
        "assistant/attempt" => {
            optional_string(object, &["outcome"], &event.typ)?;
            optional_array(object, &["stream"], &event.typ)?;
            optional_object(object, &["usage"], &event.typ)?;
        }
        "tool/call" => {
            require_id(object, &["callId", "call_id", "id"], &event.typ)?;
            optional_string(object, &["name", "tool", "toolName"], &event.typ)?;
        }
        "tool/result" => {
            require_id(object, &["callId", "call_id", "id"], &event.typ)?;
            optional_bool(object, &["ok"], &event.typ)?;
            optional_string(object, &["code", "error_code"], &event.typ)?;
            optional_object(object, &["meta"], &event.typ)?;
        }
        "step/start" => {
            optional_u64(object, &["index"], &event.typ)?;
        }
        "step/end" => {
            optional_u64(object, &["index"], &event.typ)?;
            optional_enum(object, &["reason"], STEP_REASONS, &event.typ)?;
        }
        "turn/start" => {
            optional_u64(object, &["number", "turn"], &event.typ)?;
        }
        "turn/end" => {
            optional_enum(object, &["reason"], TURN_REASONS, &event.typ)?;
            optional_u64(object, &["steps"], &event.typ)?;
        }
        "image/offload" => {
            require_u64(object, &["seq"], &event.typ)?;
            require_u64(object, &["part"], &event.typ)?;
            require_string(object, &["mediaType"], &event.typ)?;
            require_u64(object, &["bytes"], &event.typ)?;
            optional_enum(object, &["reason"], &["image_budget"], &event.typ)?;
        }
        _ => {}
    }
    Ok(())
}

fn invalid(typ: &str, detail: String) -> Error {
    Error::new(
        ErrorKind::Invalid,
        format!("session: invalid {typ} payload: {detail}"),
    )
}

fn require_u64(object: &Map<String, serde_json::Value>, keys: &[&str], typ: &str) -> Result<()> {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        return match value.as_u64() {
            Some(_) => Ok(()),
            None => Err(invalid(typ, format!("{key} must be an unsigned integer"))),
        };
    }
    Err(invalid(typ, format!("missing one of {keys:?}")))
}

fn require_string(object: &Map<String, serde_json::Value>, keys: &[&str], typ: &str) -> Result<()> {
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        return match value.as_str() {
            Some(value) if !value.trim().is_empty() => Ok(()),
            Some(_) => Err(invalid(typ, format!("{key} must not be empty"))),
            None => Err(invalid(typ, format!("{key} must be a string"))),
        };
    }
    Err(invalid(typ, format!("missing one of {keys:?}")))
}

fn require_id(object: &Map<String, serde_json::Value>, keys: &[&str], typ: &str) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            match value.as_str() {
                Some(id) if !id.trim().is_empty() => return Ok(()),
                Some(_) => return Err(invalid(typ, format!("{key} must not be empty"))),
                None => return Err(invalid(typ, format!("{key} must be a string"))),
            }
        }
    }
    Err(invalid(typ, format!("missing one of {keys:?}")))
}

fn optional_string(
    object: &Map<String, serde_json::Value>,
    keys: &[&str],
    typ: &str,
) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if !value.is_string() {
                return Err(invalid(typ, format!("{key} must be a string")));
            }
        }
    }
    Ok(())
}

fn optional_bool(object: &Map<String, serde_json::Value>, keys: &[&str], typ: &str) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if !value.is_boolean() {
                return Err(invalid(typ, format!("{key} must be a boolean")));
            }
        }
    }
    Ok(())
}

fn optional_u64(object: &Map<String, serde_json::Value>, keys: &[&str], typ: &str) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if value.as_u64().is_none() {
                return Err(invalid(typ, format!("{key} must be an unsigned integer")));
            }
        }
    }
    Ok(())
}

fn optional_object(
    object: &Map<String, serde_json::Value>,
    keys: &[&str],
    typ: &str,
) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if !value.is_object() {
                return Err(invalid(typ, format!("{key} must be an object")));
            }
        }
    }
    Ok(())
}

fn optional_array(object: &Map<String, serde_json::Value>, keys: &[&str], typ: &str) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if !value.is_array() {
                return Err(invalid(typ, format!("{key} must be an array")));
            }
        }
    }
    Ok(())
}

fn optional_enum(
    object: &Map<String, serde_json::Value>,
    keys: &[&str],
    allowed: &[&str],
    typ: &str,
) -> Result<()> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            let Some(text) = value.as_str() else {
                return Err(invalid(typ, format!("{key} must be a string")));
            };
            if !allowed.contains(&text) {
                return Err(invalid(typ, format!("{key} has unknown value {text:?}")));
            }
        }
    }
    Ok(())
}

fn optional_stop_reason(object: &Map<String, serde_json::Value>, typ: &str) -> Result<()> {
    optional_enum(object, &["stopReason", "stop_reason"], STOP_REASONS, typ)
}

#[cfg(test)]
mod tests {
    use super::event;
    use haijiawe_core::{Event, EventType};
    use serde_json::json;

    fn make_event(typ: EventType, payload: serde_json::Value) -> Event {
        Event::new("s1", typ, Some(payload))
    }

    #[test]
    fn a_message_without_text_is_readable() {
        let event = make_event(
            EventType::ASSISTANT_MESSAGE,
            json!({"stopReason": "end_turn"}),
        );
        assert!(super::event(&event).is_ok());
    }

    #[test]
    fn a_message_with_a_non_string_text_is_refused() {
        let err = event(&make_event(
            EventType::ASSISTANT_MESSAGE,
            json!({"text": 7}),
        ));
        assert!(err.is_err());
    }

    #[test]
    fn a_tool_result_with_a_non_bool_ok_is_refused() {
        let err = event(&make_event(
            EventType::TOOL_RESULT,
            json!({"callId": "c1", "ok": "yes"}),
        ));
        assert!(err.is_err());
    }

    #[test]
    fn a_turn_end_with_an_unknown_reason_is_refused() {
        let err = event(&make_event(
            EventType::TURN_END,
            json!({"reason": "finished", "steps": 1}),
        ));
        assert!(err.is_err());
    }

    #[test]
    fn an_image_offload_without_its_source_is_refused() {
        let err = event(&make_event(
            EventType::IMAGE_OFFLOAD,
            json!({"mediaType": "image/png", "bytes": 4, "reason": "image_budget"}),
        ));
        assert!(err.is_err());
    }

    #[test]
    fn the_shapes_current_writers_produce_are_accepted() {
        for candidate in [
            make_event(
                EventType::ASSISTANT_MESSAGE,
                json!({"text": "hi", "stopReason": "end_turn", "usage": {}}),
            ),
            make_event(
                EventType::ASSISTANT_MESSAGE,
                json!({"text": "legacy", "stopReason": "stop"}),
            ),
            make_event(
                EventType::TOOL_RESULT,
                json!({"callId": "c1", "ok": true, "output": "done", "meta": {}}),
            ),
            make_event(
                EventType::TOOL_CALL,
                json!({"callId": "c1", "name": "read"}),
            ),
            make_event(EventType::STEP_END, json!({"index": 1, "reason": "error"})),
            make_event(
                EventType::TURN_END,
                json!({"reason": "interrupted", "steps": 2}),
            ),
        ] {
            assert!(event(&candidate).is_ok(), "{candidate:?}");
        }
    }
}
