//! Shared event decoding and independent projections for session readers.
//!
//! `h-agent-session`, the runtime read model and `h_agent_agent`'s turn facts all
//! read the same rows. The payload vocabulary lives in [`decode`]; each
//! projection owns one domain and only the state its consumers need:
//!
//! - [`TurnState`]: open turn, running number, step count and latest retry;
//! - [`TurnHistory`]: every turn boundary and status for the full snapshot;
//! - [`TurnPreviews`]: prompt/response previews for the full snapshot;
//! - [`ApprovalProjection`]: pending, answered and decision records;
//! - [`UsageProjection`]: per-turn usage parts and running totals.
//!
//! Readers compose only the units they serve. No unit knows another unit.

mod approval;
mod decode;
mod turn;
mod usage;

pub use approval::{Approval, ApprovalDecisionRecord, ApprovalProjection};
pub use decode::{
    approval_decision, approval_request, message_usage, target_of_args, turn_end, turn_start,
    user_message, ApprovalDecisionFields, ApprovalRequestFields, TurnEndFields, TurnStartFields,
    UserMessageFields,
};
pub use turn::{
    is_abort_reason, preview, resolve_turn_number, RetryTurn, Turn, TurnHistory, TurnPreviews,
    TurnState, PROMPT_PREVIEW_CHARS, RESPONSE_PREVIEW_CHARS, TURN_ABORTED, TURN_COMPLETE,
    TURN_RUNNING,
};
pub use usage::{usage_record, UsageProjection, UsageRecord};
