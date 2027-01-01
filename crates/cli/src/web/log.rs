//! The session log adapter and recovery of turns left open by a dead process.

use super::*;

/// An `EventLog` that routes every append through the server, so the HTTP and
/// WebSocket layers see the same lines the agent writes. `read_all` is a plain
/// file read: the log is append-only and the server is the only writer.
pub(super) struct ServerLog {
    pub(super) server: Arc<h_agent_server::Server>,
    pub(super) session: String,
    /// Kept with the log so the host cannot outlive its claim accidentally:
    /// dropping this handle releases the OS lock, and every append re-checks
    /// the epoch so a host retired while a watcher was running cannot keep
    /// writing the session after a replacement host took it.
    pub(super) lease: Arc<SessionLease>,
}

impl EventLog for ServerLog {
    fn append(&self, event: &Event) -> Result<u64> {
        self.lease.ensure_current()?;
        self.server.append_event(&self.session, event)
    }

    fn last_seq(&self) -> u64 {
        self.server.last_seq(&self.session)
    }

    fn read_all(&self) -> Result<Vec<Event>> {
        let path = self.server.path(&self.session);
        match std::fs::read_to_string(path) {
            Ok(text) => parse_log(&text),
            // A brand-new session has no log yet; that is an empty projection.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("web: read log: {e}"),
            )),
        }
    }
}

/// Close a turn a dead process left open, but only when no live host owns it.
///
/// `h-agent chat --resume` already does this for its own log. `h-agent web`
/// starts a server that reuses an existing `running` session after a crash, so
/// the same recovery has to happen before the browser can send another turn:
/// otherwise the projection says a turn is running forever and every later
/// append looks like a second turn inside it.
///
/// The lease is what makes this safe. A live host holds the OS lock, so this
/// returns `Err(Conflict)`; the workspace-conflict path reports that as a
/// start-up failure, while the all-session sweep skips it. A dead host's lock
/// is gone, so the recovery can append. Every appended repair row is marked
/// `synthetic:true`: abandoned calls get a failed `tool/result`, open steps get
/// `step/end`, and the turn gets `turn/end` with `reason="interrupted"`. It is a
/// different word from `cancelled`, because a reader that offers "retry the last
/// failed turn" needs to know a person is not the one who stopped it.
pub(super) fn recover_open_turn(
    server: &h_agent_server::Server,
    data_dir: &Path,
    session_id: &str,
) -> Result<Option<(u32, usize)>> {
    let path = server.path(session_id);
    h_agent_runtime::app::recover_open_turn_with(&path, data_dir, session_id, |_, events| {
        server.append_events(session_id, events)
    })
}

/// Close every turn a dead host left open, in one pass, at `h-agent web` start.
///
/// The 409 retry only sees the session that blocks the workspace the user is
/// opening. Every other crashed session would keep reading `running` in the
/// sidebar forever. The lease is still the gate: a live host answers
/// `Conflict`, that session is skipped, and the next start tries again.
pub(super) fn recover_dead_turns(
    server: &h_agent_server::Server,
    data_dir: &Path,
) -> Result<Vec<h_agent_server::OpenTurn>> {
    let mut recovered = Vec::new();
    for open in server.open_turns()? {
        match recover_open_turn(server, data_dir, &open.session_id) {
            Ok(Some(_)) => recovered.push(open),
            // A live host owns it, or it closed while we were looking. Either
            // way this process must not write to it.
            Ok(None) => {}
            Err(error) if error.kind() == h_agent_core::ErrorKind::Conflict => {}
            Err(error) => return Err(error),
        }
    }
    Ok(recovered)
}

/// Refuse to start a second web UI over a session another live host owns, even
/// when it was idle between turns and had no open turn for recovery to find.
///
/// This is a probe, not the lifetime claim: `WebRunner::host_for` still takes
/// the lease before building the agent on every turn. The probe makes the
/// common case fail at startup with the lease sentence instead of accepting a
/// URL and failing the first message.
pub(super) fn ensure_session_available(data_dir: &Path, session_id: &str) -> Result<()> {
    let lease = SessionLease::acquire_configured(data_dir, session_id)?;
    drop(lease);
    Ok(())
}

/// Find the active session that made `POST /sessions` answer `409`, close the
/// turn a dead host left open, and return its id plus that turn.
///
/// A crash leaves the session status `running`, so the next `h-agent web`
/// process cannot create a session for the same workspace until this turn is
/// closed. Recovering only the id returned by `create_session` never ran on
/// that path: the create request failed before there was an id to recover.
pub(super) fn recover_conflicting_session(
    server: &h_agent_server::Server,
    data_dir: &Path,
    workspace: &str,
) -> Result<Option<(String, u32, usize)>> {
    let Some(session_id) = server.active_session_for_workspace(workspace)? else {
        return Ok(None);
    };
    match recover_open_turn(server, data_dir, &session_id)? {
        Some((turn, steps)) => Ok(Some((session_id, turn, steps))),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_host_log_refuses_to_append_after_the_lease_moves() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-log-lease-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let server = Arc::new(
            h_agent_server::Server::new(h_agent_server::api::Options {
                data_dir: dir.clone(),
                ..Default::default()
            })
            .expect("server"),
        );
        let id = "s_01weblease0000000000000000001";
        let lease = Arc::new(SessionLease::acquire(&dir, id).expect("first lease"));
        let log = ServerLog {
            server: Arc::clone(&server),
            session: id.to_string(),
            lease: Arc::clone(&lease),
        };
        log.append(&Event::new(
            id,
            EventType::SESSION_START,
            Some(json!({ "workspace": dir.to_string_lossy() })),
        ))
        .expect("append under the live lease");

        lease.release();
        let replacement = SessionLease::acquire(&dir, id).expect("replacement lease");
        let error = log
            .append(&Event::new(
                id,
                EventType::TURN_START,
                Some(json!({ "number": 1 })),
            ))
            .expect_err("stale host must not append");
        assert_eq!(error.kind(), h_agent_core::ErrorKind::Conflict);
        drop(replacement);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
