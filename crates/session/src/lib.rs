//! `h-agent-session`: the append-only log and the views built from it.
//!
//! The log is the only truth. Everything else in this crate is a pure function
//! of a prefix of that log: [`history::projection`] folds it into a snapshot,
//! [`log::fork`] copies a completed prefix into a new session,
//! [`history::decision`] follows one log to answer one approval, and
//! [`log::compact`] decides how much history one summary record may stand in for.
//! None of them keeps state that a restart would lose, and none of them writes
//! anywhere except the log it owns.

#![forbid(unsafe_code)]
#![forbid(unsafe_op_in_unsafe_fn)]

pub mod history;
pub mod log;

// Flat aliases keep the old `h_agent_session::<module>` paths working;
// the directories are the map, not a breaking change to the public surface.
pub use history::{decision, meta, projection, regions, trace, view};
pub use log::{blobs, compact, fork, store};

pub use history::decision::{Decision, DecisionWatcher};
pub use history::meta::SessionMeta;
pub use history::projection::{
    Approval, AssistantCall, Counters, Message, Projection, Snapshot, ToolCall, Turn,
};
pub use history::regions::{partition as partition_regions, Region, MAX_BANDS};
pub use history::trace::{AttemptSummary, StageCost, TraceGap, TraceStage, TurnTrace};
pub use history::view::{resolve_title, status, title_from_text, SessionView, TITLE_CHARS};
pub use log::blobs::{is_valid_name, Blobs};
pub use log::compact::{
    compact, compact_log, compact_with_meta, is_already_compacted, is_empty_summary,
    is_invalid_log, is_invalid_plan, last_compacted_span, open_compaction, plan_compaction,
    plan_compaction_from_store, summary_range, CompactPlan, CompactionPlanner, Summarizer,
    TruncatingSummarizer, DEFAULT_KEEP_TURNS, DEFAULT_SUMMARY_BYTES, ERR_ALREADY_COMPACTED,
    ERR_EMPTY_SUMMARY, ERR_INVALID_LOG, ERR_INVALID_PLAN,
};
pub use log::fork::{fork, ForkOptions, ForkResult};
pub use log::lease::SessionLease;
pub use log::migrate::{
    migrate_file, migrate_value, open_migrated, Migration, MigrationReport, MIGRATIONS,
};
pub use log::sqlite::SqliteLog;
pub use log::store::{
    configured, policy_for_fsync, read_values_after, read_values_before, set_policy, visit_values,
    Options, Store, StoreLock, Tail, DEFAULT_SYNC_EVERY, SYNC_INTERVAL_MS,
};

// The envelope is shared vocabulary, not this crate's type: re-export it so a
// caller can use one import for the store and the records it reads.
pub use h_agent_core::{Error, ErrorKind, Event, EventType, Result, SessionId};
