//! One session's durable input queues, as a read-only wire shape plus the one
//! write request that removes or moves a still-pending message.
//!
//! Layer L3. The queue is not server state: it is folded from `agent/inbox`
//! rows by `h_agent_agent::inbox`, the same fold the turn loop uses. This module
//! only names the shape the browser reads and the id it may cancel or move.
//!
//! Two boundaries are deliberate:
//!
//! 1. **Cancel removes, never clears.** The request names one id; an unknown id
//!    is a `404`, not a queue-wide clear. A reader that cannot name the message
//!    should not be able to delete three by accident.
//! 2. **Only pending messages are reachable.** The queue snapshot comes from
//!    the log, so a message already claimed by a running turn is gone from the
//!    snapshot and its cancel is a `404`, not a rewrite of history.

use serde::{Deserialize, Serialize};

/// One queued prompt. `source` and `at` are omitted when the row predates them,
/// so an old log reads as "not recorded" instead of a made-up origin or 1970.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// `GET /api/sessions/{id}/inbox`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub next_turn: Vec<Item>,
    pub next_step: Vec<Item>,
    /// The last log sequence the queue was folded through. A client can keep it
    /// to tell "the queue is unchanged" from "I re-read the same body".
    pub last_seq: u64,
    /// True when both queues are paused. Paused queues still list their
    /// messages; the turn loop simply does not claim them until resumed.
    #[serde(default)]
    pub paused: bool,
}

/// `POST /api/sessions/{id}/inbox/cancel`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelRequest {
    pub id: String,
}

/// Which durable queue a move destination names on the wire. `nextTurn` /
/// `nextStep` mirror the response fields of `GET …/inbox`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveQueue {
    NextTurn,
    NextStep,
}

impl MoveQueue {
    pub fn target(self) -> h_agent_agent::inbox::Target {
        match self {
            Self::NextTurn => h_agent_agent::inbox::Target::NextTurn,
            Self::NextStep => h_agent_agent::inbox::Target::NextStep,
        }
    }
}

/// `POST /api/sessions/{id}/inbox/move`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest {
    pub id: String,
    pub to_index: usize,
    /// Destination queue; omitted means reorder inside the current queue.
    #[serde(default)]
    pub to_queue: Option<MoveQueue>,
}

/// `POST /api/sessions/{id}/inbox/pause`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseRequest {
    pub paused: bool,
}

/// `POST /api/sessions/{id}/inbox/edit`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRequest {
    pub id: String,
    pub text: String,
}

/// The answer to a successful edit. `seq` is the splice row that rewrote the
/// queued text in place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditReply {
    pub id: String,
    pub seq: u64,
}

/// `POST /api/sessions/{id}/inbox/steer`: turn one queued `next-turn` message
/// into an immediate `next-step` insertion.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerRequest {
    pub id: String,
}

/// The answer to a successful queue-to-steer conversion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerReply {
    pub id: String,
    pub seq: u64,
}

/// The answer to a pause/resume. `seq` is `0` when the queue was already in the
/// requested state and no row was appended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseReply {
    pub paused: bool,
    pub seq: u64,
}

/// The answer to a successful move. `seq` is the last appended splice row: one
/// row for a same-queue reorder, two rows (remove + insert) for a cross-queue
/// move. `toIndex` is relative to the destination queue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveReply {
    pub id: String,
    pub to_index: usize,
    pub seq: u64,
}

/// The answer to a successful cancel. `seq` is the appended splice row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelReply {
    pub id: String,
    pub cancelled: bool,
    pub seq: u64,
}

impl Reply {
    pub fn from_inbox(inbox: &h_agent_agent::Inbox, last_seq: u64) -> Self {
        let row = |msg: &h_agent_agent::inbox::Msg| Item {
            id: msg.id.clone(),
            text: msg.text.clone(),
            source: msg.source.clone(),
            at: msg.at,
        };
        Self {
            next_turn: inbox.next_turn.iter().map(row).collect(),
            next_step: inbox.next_step.iter().map(row).collect(),
            last_seq,
            paused: inbox.paused,
        }
    }
}
