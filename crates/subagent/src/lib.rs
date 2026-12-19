//! Delegated child agents (port of `forge-go/internal/subagent` M5 U3).
//!
//! Layer L2. A `Runner` exposes one `subagent` tool; calling it opens a fresh
//! child session log under `<data_dir>/sessions/<fresh-id>.jsonl`, runs one
//! `h_agent_agent::Agent` turn there, and returns the child's last non-empty
//! assistant message. The event log is the only truth: final text and turn
//! counts are read back from the log, never taken from the aggregate result.
//!
//! No async runtime. Cancellation is an `Arc<AtomicBool>` carried by
//! [`Canceller`]; the agent polls it at stream boundaries, and the serial
//! semaphore polls it while a call is queued.

#![forbid(unsafe_code)]

#[path = "lifecycle/archive.rs"]
pub mod archive;
#[path = "catalog/authority.rs"]
pub mod authority;
#[path = "catalog/catalog.rs"]
pub mod catalog;
#[path = "catalog/descriptor.rs"]
pub mod descriptor;
#[path = "catalog/list.rs"]
pub mod list;
#[path = "catalog/names.rs"]
pub mod names;

#[path = "lifecycle/cancel_file.rs"]
pub mod cancel_file;
#[path = "lifecycle/child.rs"]
pub mod child;
#[path = "lifecycle/continuation.rs"]
pub mod continuation;
#[path = "lifecycle/fork.rs"]
pub(crate) mod fork;
#[path = "lifecycle/lock.rs"]
pub mod lock;
#[path = "lifecycle/options.rs"]
pub mod options;

pub mod brief;
pub mod receipt;
pub mod tools;

#[path = "runner/backend.rs"]
pub mod backend;
#[path = "runner/providers.rs"]
pub mod providers;
#[path = "runner/runner.rs"]
pub mod runner;
#[path = "runner/timing.rs"]
pub mod timing;
#[path = "runner/worktree.rs"]
pub mod worktree;

#[path = "tool/control.rs"]
pub mod control;
#[path = "tool/error_code.rs"]
pub mod error_code;
#[path = "tool/structured.rs"]
pub mod structured;
#[path = "tool/tool.rs"]
pub mod tool;

pub use archive::{admit, is_archived};
pub use authority::{ancestry, check, describe_ancestry, Caller, Verdict};
pub use backend::{
    Backend, BackendClientInfo, BackendHandshake, BackendOutcome, BackendRequest, ProcessBackend,
    SafeDiagnostic, StopReason, BACKEND_PROTOCOL_V1, BACKEND_PROTOCOL_VERSION, CANCEL_GRACE,
    DEFAULT_BACKEND_TIMEOUT,
};
pub use catalog::{CatalogEntry, CATALOG_META, SUBAGENT_CATALOG_VERSION};
pub use child::{
    child_inbox_path, child_log_path, format_stamp, is_child_id, new_child_id, ChildRun,
};
pub use continuation::{
    agent_message, settlement_notice, settlement_summary, with_result_guidance, RESULT_GUIDANCE,
};
pub use control::{
    control_tools, CODE_BUSY, CODE_NOT_AUTHORIZED, CODE_NO_CHILD, CODE_WAIT_TIMEOUT,
    INTERRUPT_NAME, LIST_NAME, SEND_NAME, WAIT_NAME,
};
pub use descriptor::{Descriptor, Inherit, Mode, ToolFilter, SUBAGENT_DESCRIPTOR_VERSION};
pub use error_code::{from_error, from_kind, Code, ALL as ERROR_CODES};
pub use list::{descendants, render_tree, resolve_name, Diagnostic, Node};
pub use lock::ChildLock;
pub use names::{
    agent_path_segments, is_agent_name, is_agent_path, join_agent_path, parent_agent_path,
    NameError, ROOT_AGENT_NAME,
};
pub use options::{
    Canceller, CatalogRender, Clock, Logger, NoopLogger, NowFn, Options, DEFAULT_MAX_ACTIVE,
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_STEPS,
};
pub use providers::Providers;
pub use runner::{CallContext, Delivery, Runner, SendReceipt};
pub use structured::{spec as structured_spec, CODE_TERMINATED, STRUCTURED_OUTPUT_TOOL};
pub use timing::{of_child, of_log, Timing};
pub use tool::{
    spec, tool_schema, DelegateArgs, CODE_BAD_OUTPUT, CODE_DEPTH_EXCEEDED, CODE_FAILED, TOOL_NAME,
};
