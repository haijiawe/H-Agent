//! Startup resumption for sessions whose latest turn a host restart interrupted.
//!
//! `recover_dead_turns` closes an open turn with `reason: "interrupted"` so the
//! log stays readable. This module decides whether the new host should also
//! send a continuation prompt to those sessions. A small state file guards
//! against a crash loop: a process that dies before `auto_resume_settle_secs`
//! leaves `unsettled`, and the next start only queues the interrupted sessions
//! in `auto-resume.pending` instead of dispatching them. Once a start survives
//! the settle window, pending sessions are resumed together with the current
//! recovery list.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h_agent_server::{OpenTurn, Server};

/// Model-visible continuation request sent to every resumed session.
pub(super) const CONTINUATION_TEXT: &str = "The host was restarted while you were working in this session. The user wants you to continue the previous work. Review the conversation, check the outcome of any interrupted tool calls before repeating them, and continue from where you stopped. Subagents that were running were interrupted too and will not reply on their own; continue them or delegate again if you still need their results.";

const STATE_FILE: &str = "auto-resume.state";
const PENDING_FILE: &str = "auto-resume.pending";
const SETTLED: &str = "settled";
const UNSETTLED: &str = "unsettled";

/// Read the previous host's settle state, store `unsettled`, and arm a timer
/// that writes `settled` once this process has stayed alive long enough.
///
/// Returns whether the *previous* host settled. A missing state file counts as
/// settled: there is no earlier crash-loop evidence to act on.
pub(super) fn arm_settle(data_dir: &Path, settle: Duration) -> bool {
    let path = state_path(data_dir, STATE_FILE);
    let previous_settled = std::fs::read_to_string(&path)
        .map(|value| value.trim() != UNSETTLED)
        .unwrap_or(true);
    if settle.is_zero() {
        let _ = write_state(&path, SETTLED);
        return previous_settled;
    }
    let _ = write_state(&path, UNSETTLED);
    let armed = path.clone();
    let _ = std::thread::Builder::new()
        .name("agent-auto-resume-settle".to_string())
        .spawn(move || {
            std::thread::sleep(settle);
            // Only settle the file this process armed; a newer process may
            // already own it and have written its own unsettled state.
            if std::fs::read_to_string(&armed)
                .map(|v| v.trim() == UNSETTLED)
                .unwrap_or(false)
            {
                let _ = write_state(&armed, SETTLED);
            }
        });
    previous_settled
}

fn write_state(path: &Path, value: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, value)
}

fn state_path(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join(name)
}

/// Decide which session ids to resume on this start.
///
/// * previous host settled: resume the sessions just recovered plus any ids
///   parked by earlier unsettled starts, then clear the parked list.
/// * previous host did not settle: park the recovered ids for a later settled
///   start and resume nothing now.
pub(super) fn select_for_resume(
    data_dir: &Path,
    previous_settled: bool,
    recovered: &[OpenTurn],
) -> Vec<String> {
    let recovered_ids = recovered.iter().map(|open| open.session_id.clone());
    if !previous_settled {
        let pending = state_path(data_dir, PENDING_FILE);
        let mut ids: Vec<String> = std::fs::read_to_string(&pending)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        let mut seen: HashSet<String> = ids.iter().cloned().collect();
        for id in recovered_ids {
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
        let _ = write_state(&pending, &ids.join("\n"));
        return Vec::new();
    }
    let pending = state_path(data_dir, PENDING_FILE);
    let mut ids: Vec<String> = std::fs::read_to_string(&pending)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    let mut seen: HashSet<String> = ids.iter().cloned().collect();
    for id in recovered_ids {
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    if pending.exists() {
        let _ = std::fs::remove_file(&pending);
    }
    ids
}

/// Arm the settle guard and dispatch continuation turns for the sessions
/// selected by [`select_for_resume`]. Returns the ids that were dispatched and
/// any failures; each failure is also written to `web.log`.
pub(super) fn resume_interrupted(
    server: &Arc<Server>,
    data_dir: &Path,
    settle: Duration,
    recovered: &[OpenTurn],
) -> (Vec<String>, Vec<(String, String)>) {
    let previous_settled = arm_settle(data_dir, settle);
    let ids = select_for_resume(data_dir, previous_settled, recovered);
    let mut dispatched = Vec::new();
    let mut failures = Vec::new();
    for id in ids {
        match server.auto_resume_turn(&id, CONTINUATION_TEXT) {
            Ok(()) => dispatched.push(id),
            Err(error) => {
                super::runner::note_diagnostics(
                    data_dir,
                    &[format!("auto-resume of session {id} failed: {error}")],
                );
                failures.push((id, error));
            }
        }
    }
    (dispatched, failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-resume-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn open(session: &str) -> OpenTurn {
        OpenTurn {
            session_id: session.to_string(),
            turn: 1,
            steps: 0,
            workspace: "/w".to_string(),
        }
    }

    #[test]
    fn first_start_is_settled_but_unsettled_previous_start_parks_ids() {
        let dir = temp_dir("settle");
        assert!(arm_settle(&dir, Duration::ZERO));
        assert_eq!(
            std::fs::read_to_string(dir.join(STATE_FILE))
                .unwrap()
                .trim(),
            SETTLED
        );
        assert_eq!(
            select_for_resume(&dir, true, &[open("s1"), open("s2")]),
            vec!["s1", "s2"]
        );
        // Previous start died before settling: park, resume nothing.
        assert!(select_for_resume(&dir, false, &[open("s3")]).is_empty());
        // Next settled start resumes parked ids and new ones once.
        assert_eq!(
            select_for_resume(&dir, true, &[open("s3"), open("s4")]),
            vec!["s3", "s4"]
        );
        assert!(select_for_resume(&dir, true, &[]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settling_thread_writes_settled_after_the_window() {
        let dir = temp_dir("timer");
        assert!(arm_settle(&dir, Duration::from_millis(50)));
        assert_eq!(
            std::fs::read_to_string(dir.join(STATE_FILE))
                .unwrap()
                .trim(),
            UNSETTLED
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if std::fs::read_to_string(dir.join(STATE_FILE))
                .map(|v| v.trim() == SETTLED)
                .unwrap_or(false)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            std::fs::read_to_string(dir.join(STATE_FILE))
                .unwrap()
                .trim(),
            SETTLED
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
