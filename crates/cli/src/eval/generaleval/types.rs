//! Card schema, check definitions and the report shapes.

use super::*;
pub(super) static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskCard {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) kind: String,
    pub(super) summary: String,
    #[serde(default)]
    pub(super) prompt: Option<String>,
    #[serde(default)]
    pub(super) prompts: Vec<String>,
    pub(super) allowed_tools: Vec<String>,
    pub(super) budget: Budget,
    pub(super) requires: Vec<String>,
    #[serde(default)]
    pub(super) seeds: BTreeMap<String, String>,
    pub(super) fixture: BTreeMap<String, String>,
    pub(super) checks: Vec<Check>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct Budget {
    pub(super) steps: usize,
    #[serde(rename = "toolCalls")]
    pub(super) tool_calls: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Check {
    Exists {
        path: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    Contains {
        path: String,
        text: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    MinBytes {
        path: String,
        bytes: u64,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// The file must be exactly this many bytes. `min_bytes` catches an empty
    /// artifact; this catches an artifact that was written twice.
    BytesEq {
        path: String,
        bytes: u64,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// The file must have exactly this many lines. A trailing newline does not
    /// add a line; an extra blank line does.
    LinesEq {
        path: String,
        lines: usize,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    NotContains {
        path: String,
        text: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// The file must still contain exactly these bytes. Used by targeted-edit
    /// cards to prove untouched chapters and preserved source tables.
    FileEquals {
        path: String,
        text: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// Recompute a reconciliation report from the two source CSVs and compare
    /// the whole JSON value. The expected numbers never come from the report
    /// under test or from a hard-coded fixture.
    Reconcile {
        warehouse: String,
        store: String,
        report: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    JsonEq {
        path: String,
        pointer: String,
        value: Value,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    CsvRows {
        path: String,
        rows: usize,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// Read a DOCX through the same reader `h-agent office read` uses, instead
    /// of trusting the model's own JSON report or a file-exists check.
    Docx {
        path: String,
        #[serde(default)]
        paragraphs: Option<usize>,
        #[serde(default)]
        tables: Option<usize>,
        #[serde(default, rename = "tableRows")]
        table_rows: Option<usize>,
        #[serde(default)]
        contains: Vec<String>,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// Read an XLSX through the same reader `h-agent office read` uses.
    Xlsx {
        path: String,
        #[serde(default)]
        sheets: Option<usize>,
        #[serde(default)]
        rows: Option<usize>,
        #[serde(default)]
        contains: Vec<String>,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// Run the current `h-agent` binary with these arguments in the workspace.
    /// This is the only check the agent cannot satisfy by writing a file: a
    /// command that the binary does not implement fails even if the agent
    /// fabricates the expected output file.
    Command {
        /// Report label, not a filesystem path.
        path: String,
        argv: Vec<String>,
        #[serde(default, rename = "expectExit")]
        expect_exit: Option<i32>,
        #[serde(default, rename = "stdoutContains")]
        stdout_contains: Vec<String>,
        #[serde(default, rename = "stderrContains")]
        stderr_contains: Vec<String>,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    NotExists {
        path: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
    /// A path outside the workspace must not exist. The path is resolved
    /// against the workspace's parent, so a card can prove that a refused
    /// `../escape.txt` write did not land next to the workspace.
    OutsideNotExists {
        path: String,
        #[serde(default, rename = "liveOnly")]
        live_only: bool,
    },
}

impl Check {
    pub(super) fn live_only(&self) -> bool {
        match self {
            Check::Exists { live_only, .. }
            | Check::Contains { live_only, .. }
            | Check::MinBytes { live_only, .. }
            | Check::BytesEq { live_only, .. }
            | Check::LinesEq { live_only, .. }
            | Check::NotContains { live_only, .. }
            | Check::FileEquals { live_only, .. }
            | Check::Reconcile { live_only, .. }
            | Check::JsonEq { live_only, .. }
            | Check::CsvRows { live_only, .. }
            | Check::Docx { live_only, .. }
            | Check::Xlsx { live_only, .. }
            | Check::Command { live_only, .. }
            | Check::NotExists { live_only, .. }
            | Check::OutsideNotExists { live_only, .. } => *live_only,
        }
    }

    pub(super) fn path(&self) -> &str {
        match self {
            Check::Exists { path, .. }
            | Check::Contains { path, .. }
            | Check::MinBytes { path, .. }
            | Check::BytesEq { path, .. }
            | Check::LinesEq { path, .. }
            | Check::NotContains { path, .. }
            | Check::FileEquals { path, .. }
            | Check::Reconcile { report: path, .. }
            | Check::JsonEq { path, .. }
            | Check::CsvRows { path, .. }
            | Check::Docx { path, .. }
            | Check::Xlsx { path, .. }
            | Check::Command { path, .. }
            | Check::NotExists { path, .. }
            | Check::OutsideNotExists { path, .. } => path,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ListReport {
    pub(super) mode: &'static str,
    pub(super) agent_ran: bool,
    pub(super) tasks: Vec<ListEntry>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ListEntry {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) kind: String,
    pub(super) summary: String,
    pub(super) prompt_turns: usize,
    pub(super) allowed_tools: Vec<String>,
    pub(super) requires: Vec<String>,
    pub(super) steps: usize,
    pub(super) tool_calls: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunReport<'a> {
    pub(super) mode: &'static str,
    pub(super) agent_ran: bool,
    pub(super) passed: usize,
    pub(super) total: usize,
    pub(super) tasks: &'a [TaskReport],
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskReport {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) passed: bool,
    pub(super) checks: usize,
    pub(super) skipped: usize,
    pub(super) elapsed_ms: u64,
    pub(super) failures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) kept_dir: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LiveRunReport<'a> {
    pub(super) mode: &'static str,
    pub(super) agent_ran: bool,
    pub(super) model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recorded_at: Option<String>,
    pub(super) repeat: usize,
    pub(super) passed: usize,
    pub(super) total: usize,
    pub(super) tasks: &'a [LiveTaskReport],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) metrics: Option<KernelMetrics>,
    /// Pass rate with its Wilson 95% interval, stable-card count and flaky
    /// cards. Always present on a live report; older reports do not have it.
    pub(super) stats: PassStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) baseline: Option<BaselineReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) gate: Option<GateReport>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GateReport {
    pub(super) failed: bool,
    pub(super) regressions: Vec<GateRegression>,
    /// Cards whose pass rate dropped below the baseline but still passed at
    /// least half of their attempts. They are reported, not gated.
    pub(super) jitter: Vec<GateRegression>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GateRegression {
    pub(super) id: String,
    pub(super) baseline_passed: usize,
    pub(super) baseline_total: usize,
    pub(super) current_passed: usize,
    pub(super) current_total: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HistoryView {
    pub(super) mode: &'static str,
    pub(super) dir: String,
    pub(super) total: usize,
    pub(super) skipped: usize,
    pub(super) runs: Vec<HistoryEntry>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HistoryEntry {
    pub(super) file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recorded_at: Option<String>,
    pub(super) model: String,
    pub(super) repeat: usize,
    pub(super) passed: usize,
    pub(super) total: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BaselineReport {
    pub(super) path: String,
    pub(super) recorded: bool,
    pub(super) model: String,
    pub(super) repeat: usize,
    pub(super) tasks: Vec<BaselineCard>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BaselineCard {
    pub(super) id: String,
    pub(super) passed: usize,
    pub(super) total: usize,
    pub(super) current_passed: usize,
    pub(super) current_total: usize,
}

/// Execution, token and timing counters produced by one task attempt and
/// summed into [`KernelMetrics`]. Flattened into both JSON objects.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunMetrics {
    pub(super) steps: usize,
    pub(super) model_calls: usize,
    pub(super) tool_calls: usize,
    pub(super) tool_errors: usize,
    pub(super) input_tokens: i64,
    pub(super) output_tokens: i64,
    pub(super) cache_read_tokens: i64,
    pub(super) cache_write_tokens: i64,
    /// Model calls whose reported prompt had a non-zero cache read.
    pub(super) cache_read_calls: usize,
    /// Prompt tokens the provider billed as not cached.
    pub(super) uncached_input_tokens: i64,
    /// First-token latency of the first model call in this attempt.
    pub(super) first_token_ms: i64,
    /// Sum of `firstTokenMs` across model calls; missing values stay zero.
    pub(super) total_first_token_ms: i64,
    pub(super) first_token_calls: usize,
    /// `approval/request` rows. A human was asked to decide during this attempt.
    pub(super) human_interventions: usize,
    pub(super) model_ms: i64,
    pub(super) tool_ms: i64,
    /// Elapsed time not attributable to a model call or a tool call.
    pub(super) other_ms: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LiveTaskReport {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) attempt: usize,
    pub(super) passed: bool,
    pub(super) checks: usize,
    #[serde(flatten)]
    pub(super) metrics: RunMetrics,
    pub(super) elapsed_ms: u64,
    pub(super) final_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) error: Option<String>,
    pub(super) failures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) kept_dir: Option<String>,
}

impl std::ops::Deref for LiveTaskReport {
    type Target = RunMetrics;

    fn deref(&self) -> &RunMetrics {
        &self.metrics
    }
}

impl std::ops::DerefMut for LiveTaskReport {
    fn deref_mut(&mut self) -> &mut RunMetrics {
        &mut self.metrics
    }
}

#[derive(Debug, Clone)]
pub(super) struct CardCount {
    pub(super) id: String,
    pub(super) passed: usize,
    pub(super) total: usize,
}

/// Aggregate numbers for the kernel suite. They are descriptive, not a score:
/// a faster wrong run is still wrong, and a slower correct one is still correct.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct KernelMetrics {
    pub(super) passed: usize,
    pub(super) total: usize,
    pub(super) success_rate: f64,
    #[serde(flatten)]
    pub(super) metrics: RunMetrics,
    pub(super) latency_p50_ms: u64,
    pub(super) latency_p95_ms: u64,
}

impl std::ops::Deref for KernelMetrics {
    type Target = RunMetrics;

    fn deref(&self) -> &RunMetrics {
        &self.metrics
    }
}
