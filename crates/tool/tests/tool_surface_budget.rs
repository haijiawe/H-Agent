//! The tool surface is prompt, and prompt is latency and money.
//!
//! Measured on this machine against one provider: a single turn with the default
//! surface sent 8237 prompt tokens, of which 599 remained when `--no-tools` was
//! passed. The difference — 7638 tokens for 23 tools, about 332 each — is paid
//! on every request, including the ones that call no tool at all.
//!
//! So the surface needs a budget like the bench metrics have one. The estimator
//! below is deterministic and offline: no tokenizer, no model, no network. It is
//! calibrated against the provider-reported count rather than pretending to be
//! exact; a gate that is 10% off but never flaky is worth more than a perfect
//! count that needs a live endpoint.
//!
//! The rule this file enforces is the same one `docs/ops/bench.md` uses: crossing a
//! declared boundary is a regression, and the boundary belongs to whoever
//! changes the surface, not to whoever happens to run the test.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h_agent_exec::Sandbox;
use h_agent_llm::ToolSpec;
use h_agent_tool::builtin::{
    AskUserTool, BrowserCheck, BrowserSessionTool, ChartTool, CheckpointTool, DataQueryTool,
    EnvironmentTool, FsApplyPatch, FsEdit, FsGlob, FsGrep, FsRead, FsWrite, GoalEndTool, JobTool,
    LspTool, OfficeEditTool, OfficeMergeTool, OfficeReadTool, OfficeSplitTool, OfficeWriteTool,
    PresentTool, ProgressTool, PtyTool, ReadImageTool, ReadMediaTool, ReadPdfTool, RepoMapTool,
    ResearchTool, SearchConfig, SessionTrace, ShellTool, TodoWriteTool, VerifyTool, WebFetchTool,
    WebSearchTool, WorktreeTool,
};
use h_agent_tool::lsp::LspServer;
use h_agent_tool::truncate::Limits;
use h_agent_tool::{AskRequest, Asker, Tool};

/// Ceiling for the whole default surface, in estimated tokens.
///
/// History, so the next person sees a direction rather than a number:
/// - before the first diet: 7966 estimated / 7638 measured on the wire (24 tools)
/// - after prose compaction: 6776 estimated
/// - 2026-11-30: `verify` joins the measured surface (it was registered but
///   omitted here), and `job` grew a persistence contract: 7080 estimated.
///   The ceiling moved with the surface; it is not headroom for future prose.
/// - 2026-11-30: `read_pdf` joins the local surface (27 tools, 7443
///   estimated). This is a new capability, not prose: the ceiling moves once
///   to 7600 and is not a reserve for the next tool.
/// - 2026-11-30: `read_media` joins after `read_pdf` (28 tools, 7683
///   estimated). Metadata parsing is local; frame/transcript actions only run
///   an operator-supplied ffmpeg/ASR command. The ceiling moves to 7700 for
///   that capability.
/// - 2026-12-12: `ask_user_question` gains fixed `options`/`multiSelect` so the
///   browser can offer real answer buttons (7834 estimated over 28 tools). The
///   schema is a capability, not prose; the ceiling moves to 7900.
/// - 2026-12-12: `shell` gains `extraWrite` for the approved one-call writable
///   roots (7939 estimated over 28 tools). The parameter is a capability and
///   the per-tool ceiling below moves with it; the surface ceiling moves to 8000.
/// - 2026-12-19: `pty` gains agent ownership, single-active-send, and
///   wait-reason semantics (`pty_forbidden`/`pty_send_active`, `waitMs`,
///   `quietForMs`, `waitReason`) so a model does not mistake dispatch for
///   success. Those are capabilities, not prose; the surface moves to 8200.
/// - 2026-12-20: `data_query` (bounded filter/group/aggregate/sort over the
///   same table reader as `data_inspect`) and `chart` (pure-Rust SVG/PNG bar / line
///   / area / pie / flow renderer) join the local surface (30 tools, 9313
///   estimated). Both are new general-delivery capabilities, not prose; the
///   surface ceiling moves to 9400 and is not a reserve for future tools.
/// - 2026-12-22: `office_read`, `office_write` and `office_edit` move from the
///   CLI's per-host wiring into the shared builtin surface (33 tools, 10500
///   estimated). They are the same native OOXML capability every host now
///   shares, not new prose; the ceiling moves to 10600 and is not a reserve
///   for future tools.
/// - 2026-12-27: `research` joins behind the same `net` + `search` capability
///   as `web_search` (34 tools, 10797 estimated). It orchestrates the two web
///   tools into a cited report, a new general-research capability rather than
///   prose; the ceiling moves to 10800 and is not a reserve for future tools.
/// - 2026-12-27: `research` grows PDF support (text-layer extraction through
///   the same reader as `read_pdf`), which adds one sentence to its
///   description (34 tools, 10808 estimated). The capability is the PDF
///   source kind, not prose; the ceiling moves to 10900.
/// - 2026-12-28: `read_image` gains `ocr`/`lang` to extract per-line text, pixel
///   boxes and confidence through a local OCR command (`tesseract` TSV or
///   `H_AGENT_OCR_CMD`), a new general-document capability rather than prose
///   (34 tools, 11053 estimated). The ceiling moves to 11100 and is not a
///   reserve for future tools.
/// - 2026-12-29: `office_merge` and `office_split` join the shared Office
///   surface, bringing the CLI's DOCX merge/split to the model as native OOXML
///   capabilities (36 tools, 11728 estimated). The ceiling moves to 11800 and
///   is not a reserve for future tools.
/// - 2027-01-02: `web_fetch` gains optional `actions` (bounded wait/click/type/
///   press browser steps before extraction), a new interactive-rendering
///   capability rather than prose (36 tools, 11996 estimated). The ceiling
///   moves to 12100 and is not a reserve for future tools.
///
/// The estimator ran within 0.5% of the provider's own count on the same
/// surface, which is why it can stand in for a live endpoint.
///
/// Next target, not yet enforced: deferred exposure (a core set by default, the
/// rest behind a search tool) would remove roughly half of what remains. That is
/// a product change, so it gets its own commit and its own ceiling.
const SURFACE_TOKEN_CEILING: usize = 12_100;

/// Ceiling for one tool's name + description + schema.
///
/// `shell` pays for the escalation and containment contract, which is
/// safety-critical text and should not be cut to win a benchmark; 650 lets it
/// keep that contract plus the `extraWrite` parameter while stopping a second
/// tool from growing into a manual.
const ONE_TOOL_TOKEN_CEILING: usize = 650;

/// Deterministic, offline estimate of how many prompt tokens a spec costs.
///
/// ASCII runs at roughly four bytes per token; a non-ASCII character (CJK, the
/// arrows and dashes in these descriptions) costs about one token each, which is
/// how the measured 7638 divided across 23 descriptions behaves. Rounding up
/// means the estimate errs high, and a gate that errs high fails early rather
/// than late.
fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut wide = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii.div_ceil(4) + wide
}

struct NoAsker;

impl Asker for NoAsker {
    fn ask(&self, _request: AskRequest) -> Result<String, String> {
        Err("no operator in this test".to_string())
    }
}

struct NamedSandbox;

impl Sandbox for NamedSandbox {
    fn name(&self) -> &str {
        "budget"
    }

    fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
        Ok(())
    }
}

/// Every builtin tool, built with fixed stubs so the surface does not depend on
/// what this machine happens to have installed.
///
/// `builtin::all` is capability-gated on purpose — that is how the tool list
/// stays truthful — but a budget test must compare like with like across
/// machines, so the capabilities here are constants rather than probes.
fn surface() -> Vec<Arc<dyn Tool>> {
    let limits = Limits::default();
    let data_dir = PathBuf::from("target").join("tool-surface-budget");
    let sandbox: Arc<dyn Sandbox> = Arc::new(NamedSandbox);
    let client = Arc::new(
        h_agent_net::Client::new(h_agent_net::ClientOptions {
            timeout: Duration::from_secs(1),
            ..h_agent_net::ClientOptions::default()
        })
        .expect("a client with default roots"),
    );
    let search = SearchConfig {
        kind: h_agent_tool::SearchKind::Json,
        endpoint: "http://127.0.0.1/search".to_string(),
        key: "budget".to_string(),
        fallbacks: Vec::new(),
    };

    vec![
        Arc::new(FsRead::new()),
        Arc::new(FsWrite::new()),
        Arc::new(FsEdit::new()),
        Arc::new(FsApplyPatch::new()),
        Arc::new(CheckpointTool::new()),
        Arc::new(FsGlob),
        Arc::new(FsGrep),
        Arc::new(RepoMapTool::new(limits)),
        Arc::new(ReadImageTool),
        Arc::new(ReadMediaTool),
        Arc::new(ReadPdfTool),
        Arc::new(DataQueryTool),
        Arc::new(ChartTool),
        Arc::new(OfficeReadTool),
        Arc::new(OfficeWriteTool::new()),
        Arc::new(OfficeEditTool::new()),
        Arc::new(OfficeMergeTool::new()),
        Arc::new(OfficeSplitTool::new()),
        Arc::new(ShellTool::new(limits).with_sandbox(Arc::clone(&sandbox))),
        Arc::new(TodoWriteTool::new(limits)),
        Arc::new(EnvironmentTool),
        Arc::new(VerifyTool::new(limits)),
        Arc::new(AskUserTool::new(Arc::new(NoAsker))),
        Arc::new(GoalEndTool::new(limits)),
        Arc::new(SessionTrace::new(limits, data_dir.join("session.jsonl"))),
        Arc::new(JobTool::new(limits, Some(Arc::clone(&sandbox)))),
        Arc::new(WebFetchTool::new(limits, Arc::clone(&client))),
        Arc::new(WebSearchTool::new(
            limits,
            Arc::clone(&client),
            search.clone(),
        )),
        Arc::new(ResearchTool::new(
            limits,
            Arc::clone(&client),
            search.clone(),
        )),
        Arc::new(PresentTool::new(limits, data_dir.clone())),
        Arc::new(ProgressTool),
        Arc::new(BrowserCheck::new()),
        Arc::new(BrowserSessionTool::new(limits)),
        Arc::new(LspTool::new(
            limits,
            vec![LspServer {
                name: "budget".to_string(),
                language: "rust".to_string(),
                command: "rust-analyzer".to_string(),
                args: Vec::new(),
                extensions: vec!["rs".to_string()],
                timeout_ms: 1_000,
            }],
        )),
        Arc::new(PtyTool::new(limits)),
        Arc::new(WorktreeTool::new(limits)),
    ]
}

fn specs() -> Vec<ToolSpec> {
    surface().iter().map(|tool| tool.spec()).collect()
}

fn cost(spec: &ToolSpec) -> usize {
    // The wire form, not the Rust struct: the model pays for the JSON it is
    // handed, including the schema's key names and punctuation.
    let wire = serde_json::to_string(spec).expect("a spec serializes");
    estimate_tokens(&wire)
}

#[test]
fn the_tool_surface_stays_within_its_token_budget() {
    let specs = specs();
    let mut rows: Vec<(usize, &str)> = specs
        .iter()
        .map(|spec| (cost(spec), spec.name.as_str()))
        .collect();
    rows.sort_unstable_by(|a, b| b.cmp(a));

    // Printed only with `--nocapture`; on failure the table is the diagnosis.
    eprintln!("{:<6} tool", "tokens");
    for (tokens, name) in &rows {
        eprintln!("{tokens:<6} {name}");
    }
    let total: usize = rows.iter().map(|(tokens, _)| tokens).sum();
    eprintln!(
        "{} tools, {total} estimated tokens (ceiling {SURFACE_TOKEN_CEILING})",
        rows.len()
    );

    assert!(
        total <= SURFACE_TOKEN_CEILING,
        "the default tool surface grew to {total} estimated tokens across {} tools, over the \
         {SURFACE_TOKEN_CEILING} ceiling. A turn pays this before the model reads the question; \
         either shrink a description or raise the ceiling with the reason in the commit message. \
         Largest first: {:?}",
        rows.len(),
        rows
    );
}

#[test]
fn no_single_tool_spends_more_than_its_budget() {
    let over: Vec<(usize, String)> = specs()
        .iter()
        .map(|spec| (cost(spec), spec.name.clone()))
        .filter(|(tokens, _)| *tokens > ONE_TOOL_TOKEN_CEILING)
        .collect();

    assert!(
        over.is_empty(),
        "these tools exceed the {ONE_TOOL_TOKEN_CEILING}-token per-tool ceiling, so one description \
         is carrying a manual: {over:?}. Move the explanation to the system prompt (paid once) or \
         to the tool's error messages (paid only when it matters)."
    );
}
