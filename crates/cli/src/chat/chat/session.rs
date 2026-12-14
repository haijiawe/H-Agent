//! Session discovery, resume and retry helpers.

use super::*;

/// Where a session's log lives, from the config's data directory.
pub(super) fn session_log_path(cfg: &Config, session_id: &str) -> PathBuf {
    let base = if cfg.data_dir.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(cfg.data_dir.trim())
    };
    base.join("sessions").join(format!("{session_id}.jsonl"))
}

/// Resolve `--retry-last` into the prompt and retry identity.
///
/// Only a turn that ended in `error`, `cancelled` or `interrupted` is retryable:
/// retrying a completed turn would ask the model to repeat work that already
/// finished, which is how a retry turns into a duplicate side effect. The new
/// turn keeps its own number (numbers stay unique) and records
/// `attempt`/`retryOf` so a reader can see it is the second attempt at the
/// older question.
pub(super) fn retry_last_turn(
    cfg: &Config,
    session_id: &str,
    stderr: &mut dyn Write,
) -> std::result::Result<(String, u32, u32), i32> {
    let path = session_log_path(cfg, session_id);
    if !path.exists() {
        return Err(runtime_error_str(
            stderr,
            &format!("--retry-last: no session log at {}", path.display()),
        ));
    }
    let store = Store::open(&path, agent_evolution_session::store::configured())
        .map_err(|e| runtime_error_str(stderr, &format!("read session: {}", e.message())))?;
    let snapshot = Projection::from_store(&store)
        .map_err(|e| runtime_error_str(stderr, &format!("read session: {}", e.message())))?;
    let Some(last) = snapshot.turns.last() else {
        return Err(runtime_error_str(
            stderr,
            "--retry-last: the session has no turn to retry",
        ));
    };
    if last.end_seq != 0
        && !matches!(
            last.end_reason.as_str(),
            "error" | "cancelled" | "interrupted"
        )
    {
        return Err(runtime_error_str(
            stderr,
            &format!(
                "--retry-last: turn {} ended as {:?}; only error, cancelled or interrupted turns are retried",
                last.number, last.end_reason
            ),
        ));
    }
    let text = snapshot
        .messages
        .iter()
        .rev()
        .find(|message| message.kind == "user" && message.turn == last.number)
        .map(|message| message.text.trim().to_string())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            runtime_error_str(
                stderr,
                &format!(
                    "--retry-last: turn {} has no user message to repeat",
                    last.number
                ),
            )
        })?;
    let attempt = if last.attempt > 1 {
        last.attempt.saturating_add(1)
    } else {
        2
    };
    let _ = writeln!(
        stderr,
        "agent-evolution chat: retrying turn {} as attempt {} (new turn)",
        last.number, attempt
    );
    Ok((text, attempt, last.number))
}

/// Resolve `--quote` into the prompt the model reads.
///
/// The log stays the only copy of the quoted text: this reads the row the seq
/// names and puts it in front of the prompt as a `> ` block, so the model sees
/// what it is answering without the log recording a second, editable copy. A
/// seq that names no row — or a row with no text, such as a `turn/start` — is
/// refused here rather than sent as an empty quotation.
pub(super) fn quote_prompt(
    cfg: &Config,
    session_id: &str,
    seq: u64,
    prompt: &str,
    stderr: &mut dyn Write,
) -> std::result::Result<String, i32> {
    let path = session_log_path(cfg, session_id);
    if !path.exists() {
        return Err(runtime_error_str(
            stderr,
            &format!("--quote: no session log at {}", path.display()),
        ));
    }
    let store = Store::open(&path, agent_evolution_session::store::configured())
        .map_err(|e| runtime_error_str(stderr, &format!("read session: {}", e.message())))?;
    let snapshot = Projection::from_store(&store)
        .map_err(|e| runtime_error_str(stderr, &format!("read session: {}", e.message())))?;
    let quoted = snapshot
        .messages
        .iter()
        .find(|message| message.seq == seq)
        .map(|message| message.text.trim().to_string())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            runtime_error_str(
                stderr,
                &format!("--quote {seq}: this session has no message with text at seq {seq}"),
            )
        })?;
    let mut block = String::new();
    for line in quoted.lines() {
        block.push_str("> ");
        block.push_str(line);
        block.push('\n');
    }
    block.push('\n');
    block.push_str(prompt);
    Ok(block)
}

/// The newest session whose `session/start` names `workspace`.
///
/// `--continue` is a lookup, not a new source of truth: it reads the same
/// `workspace` field the log already records, and only the first line of each
/// candidate. A malformed or foreign log is skipped, never repaired here.
pub(super) fn latest_session_for_workspace(data_dir: &str, workspace: &str) -> Option<String> {
    let dir = if data_dir.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(data_dir.trim())
    }
    .join("sessions");
    let entries = std::fs::read_dir(dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, String)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(recorded) = session_workspace(&path) else {
            continue;
        };
        if !same_workspace(&recorded, workspace) {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !valid_session_id(id) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        candidates.push((modified, id.to_string()));
    }
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.0));
    candidates.into_iter().next().map(|(_, id)| id)
}

/// Read the workspace from a session's first record. The first line is bounded:
/// a session start carries the system prompt, but no valid one is a megabyte.
pub(super) fn session_workspace(path: &std::path::Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(file)
        .take(1024 * 1024)
        .read_line(&mut line)
        .ok()?;
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("session/start") {
        return None;
    }
    let payload = value.get("payload")?;
    payload
        .get("workspace")
        .or_else(|| payload.get("cwd"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Compare workspace strings the way the host does: case-insensitively on
/// Windows, and after resolving symlinks and `..` when the path exists.
pub(super) fn same_workspace(left: &str, right: &str) -> bool {
    fn normalized(raw: &str) -> String {
        let path = std::path::Path::new(raw);
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut text = resolved
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string();
        if cfg!(windows) {
            text.make_ascii_lowercase();
        }
        text
    }
    normalized(left) == normalized(right)
}

/// The fingerprints from the newest `request/context` row, read backwards from
/// a bounded tail. `None` means this session has never sent a request.
pub(super) fn last_request_context(path: &std::path::Path) -> Option<(String, String)> {
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(8 * 1024 * 1024);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).ok()?;
    let tail = data.as_slice();
    for line in tail.split(|byte| *byte == b'\n').rev() {
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("request/context") {
            continue;
        }
        let Some(payload) = value.get("payload") else {
            continue;
        };
        let system = payload
            .get("systemFingerprint")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tools = payload
            .get("toolsFingerprint")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        return Some((system, tools));
    }
    None
}

/// Say whether this request's prefix still matches the last one. This is the
/// operator-facing half of the ADR's "drift must be readable": `trace` can show
/// it after the fact, but a `--cache-friendly` turn should say it before the
/// provider charges to rebuild a prefix.
pub(super) fn report_cache_prefix(
    log_path: &std::path::Path,
    system: &str,
    specs: &[agent_evolution_llm::ToolSpec],
    stderr: &mut dyn Write,
) {
    let system_fingerprint = agent_evolution_core::fingerprint(system.as_bytes());
    let tools_fingerprint = if specs.is_empty() {
        String::new()
    } else {
        agent_evolution_llm::tools_fingerprint(specs)
    };
    let Some((previous_system, previous_tools)) = last_request_context(log_path) else {
        let _ = writeln!(
            stderr,
            "agent-evolution chat: cache: no prior request in this session; this request builds the prefix"
        );
        return;
    };
    let mut moved = Vec::new();
    if previous_system != system_fingerprint {
        moved.push(format!("system {previous_system} -> {system_fingerprint}"));
    }
    if previous_tools != tools_fingerprint {
        let before = if previous_tools.is_empty() {
            "(none)"
        } else {
            previous_tools.as_str()
        };
        let after = if tools_fingerprint.is_empty() {
            "(none)"
        } else {
            tools_fingerprint.as_str()
        };
        moved.push(format!("tools {before} -> {after}"));
    }
    if moved.is_empty() {
        let tools = if tools_fingerprint.is_empty() {
            "(none)"
        } else {
            tools_fingerprint.as_str()
        };
        let _ = writeln!(
            stderr,
            "agent-evolution chat: cache: prefix unchanged (system {system_fingerprint}, tools {tools})"
        );
    } else {
        let _ = writeln!(
            stderr,
            "agent-evolution chat: cache: prefix drift: {}; the next request rebuilds from the first moved byte",
            moved.join("; ")
        );
    }
}
