use super::*;
use std::path::Path;

pub(super) fn load_state_file(path: &Path) -> Result<Inner> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                lease_error(
                    ErrorKind::Io,
                    format!("lease state dir {}: {error}", parent.display()),
                )
            })?;
        }
    }
    if !path.exists() {
        return Ok(Inner::default());
    }
    let meta = std::fs::metadata(path).map_err(|error| {
        lease_error(
            ErrorKind::Io,
            format!("lease state {}: {error}", path.display()),
        )
    })?;
    if meta.len() > MAX_STATE_BYTES {
        return Err(lease_error(
            ErrorKind::Invalid,
            format!(
                "lease state {} is too large ({} bytes)",
                path.display(),
                meta.len()
            ),
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        lease_error(
            ErrorKind::Io,
            format!("lease state {}: {error}", path.display()),
        )
    })?;
    let state: CoordinatorState = serde_json::from_slice(&bytes).map_err(|error| {
        lease_error(
            ErrorKind::Invalid,
            format!("lease state {} is not valid JSON: {error}", path.display()),
        )
    })?;
    if state.version != STATE_VERSION {
        return Err(lease_error(
            ErrorKind::Invalid,
            format!(
                "lease state {} has unsupported version {}",
                path.display(),
                state.version
            ),
        ));
    }
    for (session, record) in &state.records {
        if !is_safe_session_id(session) {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!("lease state {} has an unsafe session id", path.display()),
            ));
        }
        if record.epoch == 0 {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!(
                    "lease state {} has epoch 0 for session {session}",
                    path.display()
                ),
            ));
        }
        LeaseCoordinator::validate_owner(&record.owner).map_err(|error| {
            lease_error(
                ErrorKind::Invalid,
                format!("lease state {}: {}", path.display(), error.message()),
            )
        })?;
    }
    if state.snapshot_index > 0 && state.snapshot_term == 0 {
        return Err(lease_error(
            ErrorKind::Invalid,
            format!(
                "lease state {} has snapshot index {} with term 0",
                path.display(),
                state.snapshot_index
            ),
        ));
    }
    if state.snapshot_index == 0 && state.snapshot_term != 0 {
        return Err(lease_error(
            ErrorKind::Invalid,
            format!(
                "lease state {} has snapshot term {} at index 0",
                path.display(),
                state.snapshot_term
            ),
        ));
    }
    if state.snapshot_index > state.commit_index {
        return Err(lease_error(
            ErrorKind::Invalid,
            format!(
                "lease state {} snapshot index {} exceeds commit index {}",
                path.display(),
                state.snapshot_index,
                state.commit_index
            ),
        ));
    }
    let last_index = state.snapshot_index + state.log.len() as u64;
    if state.commit_index > last_index {
        return Err(lease_error(
            ErrorKind::Invalid,
            format!(
                "lease state {} commit index {} exceeds last index {}",
                path.display(),
                state.commit_index,
                last_index
            ),
        ));
    }
    for entry in &state.log {
        if entry.term == 0 {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!("lease state {} has log entry term 0", path.display()),
            ));
        }
        if let Some(command) = &entry.command {
            validate_command_fields(command).map_err(|message| {
                lease_error(
                    ErrorKind::Invalid,
                    format!("lease state {}: {message}", path.display()),
                )
            })?;
        }
    }
    if !state.members.is_empty() {
        validate_members(&state.members).map_err(|message| {
            lease_error(
                ErrorKind::Invalid,
                format!("lease state {}: {message}", path.display()),
            )
        })?;
    }
    if let Some(pending) = &state.pending_members {
        if state.members.is_empty() {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!(
                    "lease state {} has pending members without current members",
                    path.display()
                ),
            ));
        }
        validate_members(pending).map_err(|message| {
            lease_error(
                ErrorKind::Invalid,
                format!("lease state {}: {message}", path.display()),
            )
        })?;
        if pending == &state.members {
            return Err(lease_error(
                ErrorKind::Invalid,
                format!(
                    "lease state {} pending members equal current members",
                    path.display()
                ),
            ));
        }
    }
    let inner = Inner {
        records: state.records,
        members: state.members,
        pending_members: state.pending_members,
        raft: RaftMeta {
            term: state.term,
            voted_for: state.voted_for,
            log: state.log,
            snapshot_index: state.snapshot_index,
            snapshot_term: state.snapshot_term,
            commit_index: state.commit_index,
            last_applied: state.commit_index,
            ..RaftMeta::default()
        },
        ..Inner::default()
    };
    Ok(inner)
}

fn apply_command(
    records: &mut HashMap<String, RpcRecord>,
    command: &Command,
) -> std::result::Result<Value, RpcError> {
    match command {
        Command::Noop => Ok(json!({"ok": true})),
        Command::Membership { members, .. } => Ok(json!({"ok": true, "members": members})),
        Command::Acquire {
            session,
            owner,
            ttl_ms,
            now_ms,
        } => {
            LeaseCoordinator::validate_session(session)?;
            LeaseCoordinator::validate_owner(owner)?;
            LeaseCoordinator::validate_ttl(*ttl_ms)?;
            if let Some(current) = records.get(session) {
                if current.active && current.expires_at_ms > *now_ms {
                    return Err(RpcError::Conflict(format!(
                        "session {session} is already owned by another host"
                    )));
                }
            }
            let epoch = records
                .get(session)
                .map(|current| current.epoch.checked_add(1))
                .unwrap_or(Some(1))
                .ok_or_else(|| RpcError::Conflict("lease epoch overflow".to_string()))?;
            records.insert(
                session.clone(),
                RpcRecord {
                    epoch,
                    owner: owner.clone(),
                    expires_at_ms: now_ms.saturating_add(*ttl_ms),
                    active: true,
                },
            );
            Ok(json!({"ok": true, "epoch": epoch}))
        }
        Command::Renew {
            session,
            owner,
            epoch,
            ttl_ms,
            now_ms,
        } => {
            LeaseCoordinator::validate_session(session)?;
            LeaseCoordinator::validate_owner(owner)?;
            LeaseCoordinator::validate_ttl(*ttl_ms)?;
            LeaseCoordinator::check_current(records, session, owner, *epoch, *now_ms)?;
            if let Some(current) = records.get_mut(session) {
                current.expires_at_ms = now_ms.saturating_add(*ttl_ms);
            }
            Ok(json!({"ok": true, "epoch": epoch}))
        }
        Command::Release {
            session,
            owner,
            epoch,
        } => {
            LeaseCoordinator::validate_session(session)?;
            LeaseCoordinator::validate_owner(owner)?;
            let Some(current) = records.get_mut(session) else {
                return Err(RpcError::Conflict(format!(
                    "session {session} has no active lease"
                )));
            };
            if current.epoch != *epoch || current.owner != *owner {
                return Err(RpcError::Conflict(format!(
                    "session {session} epoch {epoch} is not owned by this host"
                )));
            }
            current.active = false;
            current.expires_at_ms = 0;
            Ok(json!({"ok": true}))
        }
    }
}

pub(super) fn apply_committed_inner(inner: &mut Inner) {
    while inner.raft.last_applied < inner.raft.commit_index {
        let index = inner.raft.last_applied + 1;
        let Some(entry) = inner.raft.entry_at(index).cloned() else {
            break;
        };
        let result = match entry.command.as_ref() {
            Some(Command::Membership { members, joint }) => {
                if *joint {
                    inner.pending_members = Some(members.clone());
                    Ok(json!({"ok": true, "members": members, "joint": true}))
                } else {
                    inner.members = members.clone();
                    inner.pending_members = None;
                    Ok(json!({"ok": true, "members": members}))
                }
            }
            Some(command) => apply_command(&mut inner.records, command),
            None => Ok(json!({"ok": true})),
        };
        inner.raft.last_applied = index;
        let stored = match result {
            Ok(value) => (200, value),
            Err(error) => (
                error.status(),
                json!({"ok": false, "message": error.message()}),
            ),
        };
        inner.responses.insert(index, stored);
        while inner.responses.len() > MAX_STORED_RESPONSES {
            let Some(oldest) = inner.responses.keys().next().copied() else {
                break;
            };
            inner.responses.remove(&oldest);
        }
    }
    maybe_compact_inner(inner);
}

fn maybe_compact_inner(inner: &mut Inner) {
    if inner.raft.log.len() < LOG_COMPACT_THRESHOLD {
        return;
    }
    let target = inner.raft.commit_index.min(inner.raft.last_applied);
    if target <= inner.raft.snapshot_index {
        return;
    }
    let Some(term) = inner.raft.term_at(target) else {
        return;
    };
    inner.raft.compact_to(target, term);
}
