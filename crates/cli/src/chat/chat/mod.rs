//! `agent-evolution chat` — run one agent turn and stream the answer to stdout.
//!
//! Layer L3. Ported from `forge-go/cmd/forge/chat.go`. The event log is the only
//! truth: every fact is appended before it is reported, so a restart never loses
//! what happened. This module owns argument parsing, session recovery and the
//! approval conversation; the agent crate owns the turn/step event order.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use agent_evolution_agent::{
    EventLog, Options as AgentOptions, ProviderSummarizer, ToolResult as AgentToolResult,
};
use agent_evolution_config::Config;
use agent_evolution_core::{Event, EventType, Result};
use agent_evolution_sandbox::{mode_from_str, Mode as SandboxMode, Spec as SandboxSpec};
use agent_evolution_session::{Projection, Store};
use agent_evolution_tool::executor::Executor;
use agent_evolution_tool::truncate::DefaultLimits;
use agent_evolution_tool::{ApprovalRequest, Approver, Call as ToolCall};
use serde_json::{json, Value};

use crate::reorder_flags;
use crate::resident::SessionLease;
use crate::{goalcmd, one_line};

mod approvals;
mod goal;
mod options;
mod run;
mod session;
mod turn;

use approvals::*;
use goal::*;
use options::*;
use run::*;
use session::*;
use turn::*;

pub(crate) use approvals::{
    approval_id, step_event, AlwaysApprover, CallLocator, RecordingApprover, ToolRunnerAdapter,
};
pub use options::is_prompt_invocation;
pub use run::run;

#[cfg(test)]
mod tests;
