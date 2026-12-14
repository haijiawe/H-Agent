//! Reading another session for a `session://` reference.
//!
//! The loop resolves `session://<id>` by calling a closure it was handed; this is
//! the closure. It knows the one fact the loop must not know — that a session is
//! `data_dir/sessions/<id>.jsonl` — and it folds the log rather than copying a
//! file: what comes out is the user and assistant text in the requested seq
//! range, in seq order, under a byte cap.
//!
//! Refusals are sentences, not codes. "no session log named x" is what the model
//! will read, so it says exactly that. A range that is empty is not an error; it
//! comes back empty and the loop records `session_empty`.

use std::path::Path;
use std::sync::Arc;

use agent_evolution_agent::sources_turn::SessionReader;
use agent_evolution_session::{Event, Store};

/// The longest session id we will turn into a file name. The same 64 the
/// `session://` grammar allows.
const MAX_ID: usize = 64;

/// A reader bound to one data directory.
pub fn reader(data_dir: &Path) -> SessionReader {
    let sessions = data_dir.join("sessions");
    Arc::new(
        move |id: &str, from: Option<u64>, to: Option<u64>, cap: usize| {
            if !valid_id(id) {
                return Err(format!(
                    "`{id}` is not a session id: letters, digits, `-` and `_`, at most {MAX_ID}"
                ));
            }
            let path = sessions.join(format!("{id}.jsonl"));
            if !path.is_file() {
                return Err(format!(
                "no session log named {id} in this data directory, so the reference was not read"
            ));
            }
            let store = Store::open(&path, agent_evolution_session::store::configured())
                .map_err(|error| format!("open {}: {}", path.display(), error.message()))?;
            let mut out = String::new();
            let mut truncated = false;
            let mut read_error: Option<String> = None;
            let walked = store.read_from(0, |event| {
                if truncated || read_error.is_some() {
                    return Ok(());
                }
                let Some((role, text)) = line_of(event) else {
                    return Ok(());
                };
                if from.map(|from| event.seq < from).unwrap_or(false) {
                    return Ok(());
                }
                if to.map(|to| event.seq > to).unwrap_or(false) {
                    return Ok(());
                }
                let row = format!("[{} {}] {}\n", event.seq, role, text.trim());
                if out.len() + row.len() > cap {
                    truncated = true;
                    return Ok(());
                }
                out.push_str(&row);
                Ok(())
            });
            if let Err(error) = walked {
                read_error = Some(format!(
                    "reading {} failed at seq {}: {}",
                    path.display(),
                    store.last_seq(),
                    error.message()
                ));
            }
            if let Some(detail) = read_error {
                return Err(detail);
            }
            if truncated {
                out.push_str(&format!(
                "… truncated at {cap} bytes. Ask for a narrower range, e.g. session://{id}#<from>-<to>\n"
            ));
            }
            Ok(out)
        },
    )
}

/// Which events carry text a reader would want, and the role to label them with.
///
/// Tool calls, stream deltas and bookkeeping rows are not conversation: a
/// reference to a session is a reference to what was said, not to every byte the
/// loop wrote. Rows that carry no text are skipped rather than summarised.
fn line_of(event: &Event) -> Option<(&'static str, &str)> {
    let role = match event.typ.as_str() {
        "user/message" => "user",
        "assistant/message" => "assistant",
        _ => return None,
    };
    let text = event.payload.as_ref()?.get("text")?.as_str()?;
    if text.trim().is_empty() {
        return None;
    }
    Some((role, text))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_that_cannot_be_a_file_name_is_refused_before_the_path_is_built() {
        let dir = std::env::temp_dir().join("agent-evolution-sessionrefs-id");
        let reader = reader(&dir);
        let err = reader("../etc/passwd", None, None, 1024).unwrap_err();
        assert!(err.contains("not a session id"), "{err}");
        let err = reader("", None, None, 1024).unwrap_err();
        assert!(err.contains("not a session id"), "{err}");
    }

    #[test]
    fn a_missing_log_is_a_sentence_not_a_panic() {
        let dir = std::env::temp_dir().join("agent-evolution-sessionrefs-missing");
        let reader = reader(&dir);
        let err = reader("nosuch", None, None, 1024).unwrap_err();
        assert!(err.contains("no session log named nosuch"), "{err}");
    }

    #[test]
    fn a_range_reads_user_and_assistant_rows_and_honours_the_cap() {
        let dir = std::env::temp_dir().join("agent-evolution-sessionrefs-read");
        let sessions = dir.join("sessions");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&sessions).expect("dirs");
        let path = sessions.join("s1.jsonl");
        let store = Store::open(&path, agent_evolution_session::store::configured()).expect("open");
        let base = agent_evolution_core::Event {
            v: 1,
            seq: 0,
            id: "e".to_string(),
            ts: 1_700_000_000_000,
            session: "s1".to_string(),
            turn: 1,
            step: 0,
            typ: String::new(),
            payload: None,
        };
        let mut rows = Vec::new();
        for (i, (typ, text)) in [
            ("user/message", "hello there"),
            ("user/message", "   "),
            ("assistant/message", "on it"),
        ]
        .iter()
        .enumerate()
        {
            let mut event = base.clone();
            event.seq = i as u64 + 1;
            event.typ = (*typ).to_string();
            event.payload = Some(serde_json::json!({"text": text}));
            rows.push(event);
        }
        for row in &rows {
            store.append(row).expect("append");
        }
        let reader = reader(&dir);
        let text = reader("s1", None, None, 4096).expect("read");
        assert!(text.contains("[1 user] hello there"), "{text}");
        assert!(text.contains("[3 assistant] on it"), "{text}");
        assert!(
            !text.contains("[2 "),
            "a row with no text is skipped, not summarised: {text}"
        );
        let only = reader("s1", Some(3), Some(3), 4096).expect("range");
        assert!(only.contains("on it"), "{only}");
        assert!(!only.contains("hello there"), "{only}");
        let cut = reader("s1", None, None, 8).expect("cap");
        assert!(cut.contains("truncated at 8 bytes"), "{cut}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
