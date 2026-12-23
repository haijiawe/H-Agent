//! Every published wire shape must survive `Value -> T -> Value` unchanged.
//!
//! `scripts/checks/check-protocol.cjs` already guards the field names against the
//! TypeScript mirror. This test covers the other half: serde's renames,
//! defaults and `skip_serializing_if` rules must not silently drop a member
//! that a client sent, and every enum-free shape must accept the same JSON
//! that the server emits. Samples are deliberately complete (all optional
//! members present) so a skipped member is visible rather than plausible.

use h_agent_protocol::*;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::fmt::Debug;

fn round_trip<T>(label: &str, value: Value)
where
    T: DeserializeOwned + Serialize + Debug + PartialEq,
{
    let typed: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("{label}: decode failed: {error}"));
    let encoded = serde_json::to_value(&typed)
        .unwrap_or_else(|error| panic!("{label}: encode failed: {error}"));
    assert_eq!(encoded, value, "{label}: round trip changed the wire shape");
}

macro_rules! check {
    ($checked:ident, $ty:ty, $value:expr_2021) => {{
        round_trip::<$ty>(stringify!($ty), $value);
        $checked += 1;
    }};
}

#[test]
fn all_61_wire_shapes_round_trip() {
    let mut checked = 0usize;

    check!(
        checked,
        Health,
        json!({"status": "ok", "protocol": 1, "version": "0.1.0", "uptimeMs": 12})
    );
    check!(
        checked,
        SessionSummary,
        json!({
            "id": "s1",
            "title": "a title",
            "createdAt": 1,
            "updatedAt": 2,
            "status": "idle",
            "lastSeq": 3,
            "turns": 1,
            "workspace": "/w",
            "model": "m",
            "archived": true
        })
    );
    check!(
        checked,
        SessionDetail,
        json!({
            "id": "s1",
            "title": "a title",
            "createdAt": 1,
            "updatedAt": 2,
            "status": "idle",
            "lastSeq": 3,
            "turns": 1,
            "workspace": "/w",
            "model": "m",
            "archived": true,
            "pendingApproval": {
                "approvalId": "a1",
                "callId": "c1",
                "tool": "fs.write",
                "args": {"path": "x"},
                "reason": "because",
                "requestedAt": 4,
                "timeoutMs": 5
            },
            "workbench": "general"
        })
    );
    check!(
        checked,
        PendingApproval,
        json!({
            "approvalId": "a1",
            "callId": "c1",
            "tool": "fs.write",
            "args": {"path": "x"},
            "reason": "because",
            "requestedAt": 4,
            "timeoutMs": 5
        })
    );
    check!(
        checked,
        SessionList,
        json!({
            "sessions": [{
                "id": "s1",
                "title": "a title",
                "createdAt": 1,
                "updatedAt": 2,
                "status": "idle",
                "lastSeq": 3,
                "turns": 1,
                "workspace": "/w",
                "model": "m",
                "archived": true
            }],
            "nextCursor": "c"
        })
    );
    check!(
        checked,
        CreateSessionRequest,
        json!({
            "workspace": "/w",
            "model": "m",
            "profile": "p",
            "workbench": "general"
        })
    );
    check!(
        checked,
        WorkbenchCatalog,
        json!({"workbenches": [{
            "slug": "general",
            "name": "General",
            "description": "d",
            "emoji": "e",
            "dock": "none",
            "tabs": ["chat"],
            "tools": ["fs.read"],
            "deny": [],
            "skills": [],
            "experts": [],
            "model": "m",
            "builtin": true,
            "path": "/w/general"
        }]})
    );
    check!(
        checked,
        WorkbenchInfo,
        json!({
            "slug": "general",
            "name": "General",
            "description": "d",
            "emoji": "e",
            "dock": "none",
            "tabs": ["chat"],
            "tools": ["fs.read"],
            "deny": [],
            "skills": [],
            "experts": [],
            "model": "m",
            "builtin": true,
            "path": "/w/general"
        })
    );
    check!(
        checked,
        SwitchWorkbenchRequest,
        json!({"workbench": "general"})
    );
    check!(
        checked,
        SwitchWorkbenchResponse,
        json!({
            "sessionId": "s1",
            "workbench": "general",
            "from": "old",
            "seq": 3
        })
    );
    check!(
        checked,
        DeleteSessionResponse,
        json!({"sessionId": "s1", "deleted": true})
    );
    check!(checked, ArchiveSessionRequest, json!({"reason": "done"}));
    check!(
        checked,
        ArchiveSessionResponse,
        json!({"sessionId": "s1", "archived": true, "seq": 3})
    );
    check!(checked, RenameSessionRequest, json!({"title": "new"}));
    check!(
        checked,
        RenameSessionResponse,
        json!({"sessionId": "s1", "title": "new", "seq": 3})
    );
    check!(checked, CommandRequest, json!({"command": "/help"}));
    check!(
        checked,
        CommandResponse,
        json!({"sessionId": "s1", "command": "/help", "name": "help", "seq": 3})
    );
    check!(
        checked,
        CreateSessionResponse,
        json!({
            "session": {
                "id": "s1",
                "title": "a title",
                "createdAt": 1,
                "updatedAt": 2,
                "status": "idle",
                "lastSeq": 3,
                "turns": 1,
                "workspace": "/w",
                "model": "m",
                "archived": true
            },
            "lastSeq": 3
        })
    );
    check!(checked, ForkSessionRequest, json!({"atSeq": 3}));
    check!(
        checked,
        EventsPage,
        json!({
            "sessionId": "s1",
            "from": 1,
            "to": 3,
            "lastSeq": 3,
            "events": [{"seq": 1}],
            "nextAfter": 3
        })
    );
    check!(
        checked,
        Attachment,
        json!({
            "kind": "file",
            "path": "notes.txt",
            "data": "aGk=",
            "mediaType": "text/plain",
            "name": "notes.txt"
        })
    );
    check!(
        checked,
        PostMessageRequest,
        json!({
            "text": "hello",
            "attachments": [{
                "kind": "file",
                "path": "notes.txt",
                "data": "aGk=",
                "mediaType": "text/plain",
                "name": "notes.txt"
            }],
            "plan": true
        })
    );
    check!(
        checked,
        FileWriteRequest,
        json!({
            "path": "notes.txt",
            "text": "hi",
            "expectedSha256": "00"
        })
    );
    check!(checked, FileRevertRequest, json!({"path": "notes.txt"}));
    check!(
        checked,
        AttachmentRef,
        json!({
            "kind": "file",
            "id": "0123456789abcdef0123456789abcdef",
            "mediaType": "text/plain",
            "name": "notes.txt",
            "bytes": 2,
            "path": "notes.txt"
        })
    );
    check!(
        checked,
        PostMessageResponse,
        json!({"seq": 3, "accepted": true, "deduplicated": false})
    );
    check!(checked, SteerRequest, json!({"text": "keep going"}));
    check!(
        checked,
        SteerResponse,
        json!({"seq": 4, "accepted": true, "deduplicated": false})
    );
    check!(
        checked,
        CancelResponse,
        json!({"cancelled": true, "seq": 5})
    );
    check!(
        checked,
        ApprovalDecisionRequest,
        json!({"decision": "allow", "note": "ok"})
    );
    check!(
        checked,
        ApprovalDecisionResponse,
        json!({"approvalId": "a1", "decision": "allow", "seq": 6})
    );
    check!(
        checked,
        APIError,
        json!({
            "code": "bad_request",
            "message": "bad",
            "details": {"field": "x"}
        })
    );
    check!(
        checked,
        ErrorResponse,
        json!({
            "error": {
                "code": "bad_request",
                "message": "bad",
                "details": {"field": "x"}
            }
        })
    );
    check!(
        checked,
        StreamSession,
        json!({
            "id": "s1",
            "createdAt": 1,
            "updatedAt": 2,
            "status": "idle",
            "lastSeq": 3,
            "turns": 1,
            "workspace": "/w",
            "model": "m"
        })
    );
    check!(
        checked,
        SnapshotFrame,
        json!({
            "kind": "snapshot",
            "protocol": 1,
            "lastSeq": 3,
            "session": {
                "id": "s1",
                "createdAt": 1,
                "updatedAt": 2,
                "status": "idle",
                "lastSeq": 3,
                "turns": 1,
                "workspace": "/w",
                "model": "m"
            }
        })
    );
    check!(
        checked,
        EventFrame,
        json!({"kind": "event", "protocol": 1, "event": {"seq": 1}})
    );
    check!(
        checked,
        DeltaFrame,
        json!({
            "kind": "delta",
            "protocol": 1,
            "turn": 1,
            "step": 2,
            "seq": 3,
            "text": "hi"
        })
    );
    check!(
        checked,
        DeltaFrame,
        json!({
            "kind": "delta",
            "protocol": 1,
            "turn": 1,
            "step": 2,
            "seq": 3,
            "text": "",
            "reasoning": "先想"
        })
    );
    check!(
        checked,
        ErrorFrame,
        json!({
            "kind": "error",
            "protocol": 1,
            "fatal": true,
            "error": {
                "code": "internal_error",
                "message": "bad",
                "details": {"field": "x"}
            }
        })
    );
    check!(checked, PongFrame, json!({"kind": "pong", "protocol": 1}));
    check!(checked, PingFrame, json!({"kind": "ping"}));
    check!(
        checked,
        TerminalRunFrame,
        json!({"kind": "run", "command": "cargo test", "cwd": "sub"})
    );
    check!(checked, TerminalCancelFrame, json!({"kind": "cancel"}));
    check!(
        checked,
        TerminalStartFrame,
        json!({
            "kind": "start",
            "protocol": 1,
            "command": "cargo test",
            "cwd": "/w"
        })
    );
    check!(
        checked,
        TerminalOutputFrame,
        json!({
            "kind": "output",
            "protocol": 1,
            "stream": "stdout",
            "text": "ok\n"
        })
    );
    check!(
        checked,
        TerminalExitFrame,
        json!({
            "kind": "exit",
            "protocol": 1,
            "exitCode": 0,
            "durationMs": 12,
            "cancelled": false,
            "stdoutTail": "ok\n",
            "stderrTail": ""
        })
    );
    check!(
        checked,
        TerminalDeniedFrame,
        json!({"kind": "denied", "protocol": 1, "reason": "no terminal"})
    );
    check!(
        checked,
        MemoryEntry,
        json!({
            "v": 1,
            "seq": 2,
            "id": "m1",
            "ts": 3,
            "scope": "global",
            "workspace": "",
            "text": "remember this"
        })
    );
    check!(
        checked,
        MemoryForgetRow,
        json!({
            "v": 1,
            "seq": 2,
            "id": "m2",
            "ts": 3,
            "scope": "project",
            "workspace": "/w",
            "forget": "m1"
        })
    );
    check!(
        checked,
        MemoryList,
        json!({
            "entries": [{
                "v": 1,
                "seq": 2,
                "id": "m1",
                "ts": 3,
                "scope": "global",
                "workspace": "",
                "text": "remember this"
            }],
            "path": "/data/memory/memory.jsonl"
        })
    );
    check!(
        checked,
        MemoryRememberRequest,
        json!({"scope": "project", "workspace": "/w", "text": "remember this"})
    );
    check!(checked, MemoryForgetRequest, json!({"id": "m1"}));
    check!(
        checked,
        MemoryCompactRequest,
        json!({"scope": "project", "workspace": "/w", "dryRun": true})
    );
    check!(
        checked,
        ForgottenMemory,
        json!({
            "id": "m1",
            "seq": 1,
            "text": "old",
            "keptId": "m2",
            "keptSeq": 2,
            "keptText": "new"
        })
    );
    check!(
        checked,
        MemoryCompactReport,
        json!({
            "dryRun": true,
            "considered": 2,
            "kept": 1,
            "forgotten": [{
                "id": "m1",
                "seq": 1,
                "text": "old",
                "keptId": "m2",
                "keptSeq": 2,
                "keptText": "new"
            }],
            "path": "/data/memory/memory.jsonl"
        })
    );
    check!(
        checked,
        SearchReport,
        json!({
            "query": "needle",
            "sessions": 2,
            "truncated": true,
            "hits": [{
                "sessionId": "s1",
                "title": "a title",
                "seq": 3,
                "type": "user/message",
                "snippet": "needle",
                "turn": 1
            }],
            "diagnostics": ["bad.jsonl: permission denied"]
        })
    );
    check!(
        checked,
        SearchHit,
        json!({
            "sessionId": "s1",
            "title": "a title",
            "seq": 3,
            "type": "user/message",
            "snippet": "needle",
            "turn": 1
        })
    );
    check!(
        checked,
        PlanItem,
        json!({"text": "do it", "status": "pending"})
    );
    check!(
        checked,
        Plan,
        json!({
            "todos": [{"text": "do it", "status": "pending"}],
            "updatedAtSeq": 3
        })
    );
    check!(
        checked,
        ActivityCall,
        json!({
            "callId": "c1",
            "tool": "fs.read",
            "state": "ok",
            "turn": 1,
            "seq": 3
        })
    );
    check!(
        checked,
        Activity,
        json!({"calls": [{
            "callId": "c1",
            "tool": "fs.read",
            "state": "ok",
            "turn": 1,
            "seq": 3
        }]})
    );

    assert_eq!(
        checked, 61,
        "the wire surface grew or shrank; update this test and docs/contracts"
    );
}
