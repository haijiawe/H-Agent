//! Persistent MCP connection log.
//!
//! Every dial attempt the runtime or `h-agent mcp probe` makes appends one JSON
//! line to `<dataDir>/mcp/connections.jsonl`. The file is bounded: when it
//! would exceed [`MCP_CONNECTION_LOG_LIMIT`] records the oldest lines are
//! dropped before the new one is appended. Writes are serialized in-process so
//! two servers connecting at once cannot interleave a half line.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Maximum records kept in `connections.jsonl`.
pub const MCP_CONNECTION_LOG_LIMIT: usize = 200;

/// One connection attempt, whether it succeeded or not. `error` is empty on
/// success; `toolCount` is the number of tools the server advertised and
/// `hiddenTools` how many of them the allow/deny lists filtered out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MCPConnectionLogEntry {
    /// UTC RFC3339 timestamp, filled by [`append_mcp_connection_log`] when empty.
    pub at: String,
    pub server: String,
    pub transport: String,
    /// `runtime` for a session wiring attempt, `probe` for `h-agent mcp probe`
    /// or the settings page's probe button.
    pub source: String,
    /// `connected`, `dial_failed`, `initialize_failed`, `tools_failed`,
    /// `headers_failed` or `unauthorized`.
    pub status: String,
    pub ok: bool,
    pub tool_count: usize,
    pub hidden_tools: usize,
    pub error: String,
}

/// The file backing the connection log. Kept here so the CLI, server and
/// runtime cannot drift on the path.
pub fn mcp_connection_log_path(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("mcp").join("connections.jsonl")
}

static APPEND_LOCK: Mutex<()> = Mutex::new(());

/// Append one record, trimming old lines when the file is at its cap. Errors
/// are returned so a caller can decide whether a read-only data directory is
/// fatal; the runtime treats them as a note, never as a connection failure.
pub fn append_mcp_connection_log(
    data_dir: &str,
    entry: &MCPConnectionLogEntry,
) -> std::io::Result<()> {
    let _guard = APPEND_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut entry = entry.clone();
    if entry.at.trim().is_empty() {
        entry.at = now_rfc3339();
    }
    let path = mcp_connection_log_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();
    if lines.len() >= MCP_CONNECTION_LOG_LIMIT {
        let keep_from = lines.len() + 1 - MCP_CONNECTION_LOG_LIMIT;
        lines.drain(..keep_from);
    }
    lines.push(serde_json::to_string(&entry).map_err(std::io::Error::other)?);
    let mut body = lines.join("\n");
    body.push('\n');
    fs::write(&path, body)
}

/// Read the most recent `limit` records, newest first. Malformed lines are
/// skipped rather than making the whole log unreadable; `limit == 0` returns
/// every kept record (still capped at [`MCP_CONNECTION_LOG_LIMIT`]).
pub fn read_mcp_connection_log(data_dir: &str, limit: usize) -> Vec<MCPConnectionLogEntry> {
    let path = mcp_connection_log_path(data_dir);
    let Ok(body) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let cap = if limit == 0 {
        MCP_CONNECTION_LOG_LIMIT
    } else {
        limit.min(MCP_CONNECTION_LOG_LIMIT)
    };
    let mut entries: Vec<MCPConnectionLogEntry> = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    entries.reverse();
    entries.truncate(cap);
    entries
}

fn now_rfc3339() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    rfc3339_from_epoch(seconds)
}

fn rfc3339_from_epoch(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rem = seconds % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-mcp-log-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn entries_are_newest_first_and_survive_a_round_trip() {
        let dir = temp_dir("roundtrip");
        let data = dir.to_string_lossy().to_string();
        for (index, status) in ["dial_failed", "connected"].into_iter().enumerate() {
            append_mcp_connection_log(
                &data,
                &MCPConnectionLogEntry {
                    server: format!("s{index}"),
                    transport: "stdio".into(),
                    source: "runtime".into(),
                    status: status.into(),
                    ok: status == "connected",
                    tool_count: index,
                    hidden_tools: index,
                    error: String::new(),
                    at: String::new(),
                },
            )
            .expect("append");
        }
        let entries = read_mcp_connection_log(&data, 10);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].status, "connected");
        assert!(entries[0].ok);
        assert!(entries[0].at.ends_with('Z'), "{}", entries[0].at);
        assert_eq!(entries[1].status, "dial_failed");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_log_is_bounded_and_limit_is_applied_after_reversing() {
        let dir = temp_dir("bounded");
        let data = dir.to_string_lossy().to_string();
        for index in 0..(MCP_CONNECTION_LOG_LIMIT + 5) {
            append_mcp_connection_log(
                &data,
                &MCPConnectionLogEntry {
                    server: format!("s{index}"),
                    status: "connected".into(),
                    ok: true,
                    ..MCPConnectionLogEntry::default()
                },
            )
            .expect("append");
        }
        let all = read_mcp_connection_log(&data, 0);
        assert_eq!(all.len(), MCP_CONNECTION_LOG_LIMIT);
        assert_eq!(all[0].server, format!("s{}", MCP_CONNECTION_LOG_LIMIT + 4));
        let tail = read_mcp_connection_log(&data, 3);
        assert_eq!(tail.len(), 3);
        assert_eq!(tail[2].server, format!("s{}", MCP_CONNECTION_LOG_LIMIT + 2));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn malformed_lines_and_a_missing_file_are_skipped() {
        let dir = temp_dir("malformed");
        let data = dir.to_string_lossy().to_string();
        assert!(read_mcp_connection_log(&data, 5).is_empty());
        let path = mcp_connection_log_path(&data);
        fs::create_dir_all(path.parent().expect("parent")).expect("mcp dir");
        fs::write(
            &path,
            "not json\n{\"server\":\"ok\",\"status\":\"connected\",\"ok\":true}\n",
        )
        .expect("seed");
        let entries = read_mcp_connection_log(&data, 5);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].server, "ok");
        let _ = fs::remove_dir_all(dir);
    }
}
